// The compact look at the person's text size: a line of the log is as
// high as the scaled text, an item's chrome scales with it, and what
// the model counts in lines still fits its box exactly.

import 'dart:math';
import 'dart:ui' show SemanticsAction, Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/rendering.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart'
    show Command, LinkPreview, Snapshot, generalChannel;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/drafts.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/sidebar.dart' show Pressable;
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart';
import 'package:lalia/ui/watch.dart';

import 'support/app.dart';
import 'support/commands.dart';
import 'support/crowded.dart';
import 'support/shared_peer.dart';
import 'support/shared_screens.dart';
import 'support/hegel.dart';
import 'support/room.dart';
import 'support/wire.dart';

/// The person can review text of an earlier device.
final _recovered = Snapshot.fromJson({
  'rev': 1,
  'online': false,
  'network_id': 'ab' * 32,
  'local_endpoint': 'cd' * 32,
  'routes': <String, Object?>{},
  'rows': <Object?>[],
  'chats': [generalChannel.toJson()],
  'recovered_work': [
    {'chat': '#general', 'text': 'private', 'note': null},
  ],
});

class _FullDisk implements DraftFile {
  @override
  (String, int) open(DraftProfile profile) => ('here', 1);
  @override
  Uint8List? read() => null;
  @override
  void replace(Uint8List? contents) => throw DraftFailure.full;
  @override
  String setAside() => fail('No draft file to set aside');
  @override
  void close() {}
}

const FileKey sample = (chat: '#dev', sender: 'mira', id: 'case');

Finder msg(String chat, String id) => byId('msg:$chat:$id');

Finder log(String chat) =>
    find.descendant(of: pane(chat), matching: find.byType(Log));

/// The app with the platform's text [scale], in a window of [size].
Future<Store> scaled(WidgetTester tester, double scale, Size size) {
  tester.platformDispatcher.textScaleFactorTestValue = scale;
  addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
  return pumpApp(tester, size: size);
}

/// The height of a line of the log on screen.
double lineOf(WidgetTester tester) =>
    lineHeight * lineScale(tester.element(find.byType(PaneView).first));

/// #dev with [under] stacked below it at text [scale], in a window whose
/// strip is exactly [lines] scaled lines high.
Future<Store> stackOf(
  WidgetTester tester,
  double scale,
  List<String> under, {
  required int lines,
}) async {
  final store = await scaled(tester, scale, const Size(1280, 2400));
  store.dispatch(const SelectChat('#dev'));
  await tester.pump();
  await tester.pump();
  final strip = tester.getSize(pane('#dev')).height;
  tester.view.physicalSize = Size(1280, 2400 - strip + lineOf(tester) * lines);
  for (final chat in under) {
    store.dispatch(SelectChat(chat, beside: true));
    store.dispatch(const Consume());
  }
  await tester.pump();
  await tester.pump();
  await tester.pump();
  return store;
}

/// The text on screen that is given less height than its lines need,
/// and so is cut by whatever holds it.
List<String> cutText(WidgetTester tester) => [
  for (final text in tester.renderObjectList<RenderParagraph>(
    find.bySubtype<RichText>(),
  ))
    if (text.hasSize &&
        text.size.height + 0.5 < text.getMaxIntrinsicHeight(text.size.width))
      '"${text.text.toPlainText()}" has ${text.size.height} of '
          '${text.getMaxIntrinsicHeight(text.size.width)}',
];

/// What is set within a line of text and reaches outside it, over
/// the line below, and what is said in a log and reaches off its side.
List<String> spilled(WidgetTester tester) {
  // On screen: what is set within a line is drawn at the line's scale.
  Rect at(RenderBox box) => MatrixUtils.transformRect(
    box.getTransformTo(null),
    Offset.zero & box.size,
  );
  final found = <String>[];
  for (final text in tester.renderObjectList<RenderParagraph>(
    find.bySubtype<RichText>(),
  )) {
    if (!text.hasSize) continue;
    final rect = at(text).inflate(0.5);
    text.visitChildren((child) {
      if (child is RenderBox && at(child).expandToInclude(rect) != rect) {
        found.add('"${text.text.toPlainText()}" at $rect holds ${at(child)}');
      }
    });
  }
  for (final log in find.byType(Log).evaluate()) {
    final within = tester.getRect(find.byWidget(log.widget)).inflate(0.5);
    for (final text in tester.renderObjectList<RenderParagraph>(
      find.descendant(
        of: find.byWidget(log.widget),
        matching: find.bySubtype<RichText>(),
      ),
    )) {
      final rect = at(text);
      if (rect.left < within.left || rect.right > within.right) {
        found.add('"${text.text.toPlainText()}" at $rect is outside $within');
      }
    }
  }
  return found;
}

/// Icons not scaled with a line, or buttons too small for them. The
/// smallest targets are the sidebar's foot and Attach (24), the narrow
/// header's actions (27) and a message's menu (one line high).
List<String> wrongIcons(WidgetTester tester) {
  final found = <String>[];
  // An icon is a character of a font. Check what is actually drawn.
  final marks = find.descendant(
    of: find.byType(Icon),
    matching: find.byType(RichText),
  );
  for (final icon in marks.evaluate()) {
    // The network chooser and its dialogs can precede the first pane.
    final scale = lineScale(icon);
    final line = lineHeight * scale;
    final want = scale.clamp(1.0, 1.5);
    final glyph = icon.findAncestorWidgetOfExactType<Glyph>();
    if (glyph == null) {
      found.add('$icon is sized on its own');
      continue;
    }
    final mark = icon.widget;
    if (mark is! RichText) fail('Expected the character of $icon');
    final drawn = mark.text.style!.fontSize!;
    if ((drawn - glyph.size * want).abs() > 0.01) {
      found.add('${glyph.icon} of ${glyph.size} is $drawn');
    }
    icon.visitAncestorElements((button) {
      final least = switch (button.widget) {
        IconButton() => Size.square(27 * want),
        PopupMenuButton() => Size(28 * want, line),
        Pressable() => Size.square(24 * want),
        _ => null,
      };
      if (least == null) return true;
      final size = button.size!;
      if (size.width + 0.01 < max(drawn, least.width) ||
          size.height + 0.01 < max(drawn, least.height)) {
        found.add('${glyph.icon} of $drawn is in a button of $size');
      }
      return false;
    });
  }
  return found;
}

/// A link and a word with nowhere to break, each wider than a narrow
/// pane at any text size.
const longLink =
    'https://averylonghostnamewithnowheretobreak.example.org/a/long/path/'
    'with_nowhere_to_break_in_it_at_all_0123456789_0123456789_0123456789';
const longWord =
    'Donaudampfschiffahrtselektrizitaetenhauptbetriebswerkbauunterbeamten'
    'gesellschaftskapitaensmuetzenabzeichen';

void checkFit(WidgetTester tester, String why) {
  expect(tester.takeException(), isNull, reason: why);
  expect(cutText(tester), isEmpty, reason: why);
  expect(spilled(tester), isEmpty, reason: why);
  expect(wrongIcons(tester), isEmpty, reason: why);
  expect(crowded(tester), isEmpty, reason: why);
}

void checkTitle(WidgetTester tester, String chat) {
  final title = find
      .descendant(of: pane(chat), matching: find.text(chat))
      .first;
  final text = tester.renderObject<RenderParagraph>(
    find.descendant(of: title, matching: find.byType(RichText)),
  );
  final visible = MatrixUtils.transformRect(
    text.getTransformTo(null),
    Offset.zero & text.size,
  );
  expect(text.didExceedMaxLines, isFalse, reason: 'ellipsized $chat');
  expect(
    visible.width,
    greaterThanOrEqualTo(text.getMaxIntrinsicWidth(double.infinity) - 0.01),
  );
  expect(visible.intersect(tester.getRect(pane(chat))), visible);
  expect(title.hitTestable(), findsOneWidget);
}

void main() {
  const failure =
      'No room for chat drafts. Free disk space. '
      'You can still send chat messages. Pending and unsent posts may be held '
      'only in memory and lost when you close this window. Copy them first.';
  Future<Store> failedSave() async {
    final store = Store(
      Wire(ReferenceMachine())..hold = true,
      clientId: 'a',
      drafts: SessionDrafts(NetworkDraftStorage(_FullDisk())),
    )..dispatch(CoreSnapshot(_recovered));
    addTearDown(store.dispose);
    store.dispatch(const SelectChat('#general'));
    store.dispatch(const DraftChanged('#general', 'typed', 5, 5));
    await store.flushDrafts();
    expect(store.draftError, failure);
    return store;
  }

  testWidgets(
    'draft actions follow the bar inside a wide window and keep focus',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1920, 900);
      addTearDown(tester.view.reset);
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      final store = await failedSave();
      Future<void> resize(double width) async {
        await tester.pumpWidget(
          MaterialApp(
            theme: Look.standard.theme(),
            home: Center(
              child: SizedBox(
                width: width,
                child: Shell(store: store, passOn: false),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        checkFit(tester, 'shell $width in 1920');
      }

      await resize(1920);
      expect(find.text('Review drafts').hitTestable(), findsOneWidget);
      await tabTo(tester, 'review-drafts');
      await resize(320);
      expect(find.text('Review drafts'), findsNothing);
      expect(byHint('Review drafts').hitTestable(), findsOneWidget);
      expect(focusedId(), 'review-drafts');
      await pressKey(tester, LogicalKeyboardKey.enter);
      await tester.pumpAndSettle();
      expect(find.text('private'), findsOneWidget);
      await pressKey(tester, LogicalKeyboardKey.escape);
      await tester.pumpAndSettle();
      expect(typingIn(tester), ['#general']);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets('a reply does not replace the refusal being read', (
    tester,
  ) async {
    final store = await scaled(tester, 3, const Size(320, 480));
    store.dispatch(Inject(Command.retry(chat: '#missing', id: 'x')));
    await tester.pumpAndSettle();
    expect(byId('review-drafts'), findsNothing);
    await clickButton(tester, 'status');
    store.dispatch(Inject(Command.online(true)));
    await tester.pumpAndSettle();
    expect(store.state.lastError, isNull);
    expect(
      find.descendant(
        of: byId('dialog'),
        matching: find.text('Refused: unknown chat'),
      ),
      findsOneWidget,
    );
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.text('Refused: unknown chat'), findsNothing);
    expect(typingIn(tester), ['#general']);
  });

  for (final scale in [0.8, 1.0, 3.0]) {
    testWidgets(
      'read a failed save and review its pending draft at 320px and ${scale}x',
      (tester) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(320, 480);
        addTearDown(tester.view.reset);
        tester.platformDispatcher.textScaleFactorTestValue = scale;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final store = await failedSave();
        await tester.pumpWidget(LaliaApp(store: store));
        await tester.pumpAndSettle();
        await tester.enterText(composer('#general'), 'unsent');
        await tester.pumpAndSettle();
        checkFit(tester, 'draft failure');
        final status = tester.getSemantics(byId('status')).getSemanticsData();
        expect(status.label, failure);
        expect(status.flagsCollection.isLiveRegion, isTrue);
        final platform = Theme.of(tester.element(byId('status'))).platform;
        final desktop = platform == TargetPlatform.linux;
        for (final id in ['review-drafts', 'status']) {
          final data = tester.getSemantics(byId(id)).getSemanticsData();
          expect(data.hasAction(SemanticsAction.tap), isTrue, reason: id);
          expect(
            data.flagsCollection.isFocused,
            isNot(Tristate.none),
            reason: id,
          );
          // Flutter's Focus omits the input focus action on iOS.
          if (platform != TargetPlatform.iOS) {
            expect(focusActions(tester, id), 1, reason: id);
          }
          expect(byId(id).hitTestable(), findsOneWidget);
          if (!desktop) {
            expect(
              tester.getSize(byId(id)).shortestSide,
              greaterThanOrEqualTo(48),
            );
          }
        }
        if (desktop) {
          await tabTo(tester, 'status');
          await pressKey(tester, LogicalKeyboardKey.enter);
        } else {
          await click(tester, byId('status'));
        }
        await tester.pumpAndSettle();
        checkFit(tester, 'status details');
        expect(typingIn(tester), isEmpty);
        final words = find.descendant(
          of: byId('dialog'),
          matching: find.text(failure),
        );
        final text = tester.renderObject<RenderParagraph>(
          find.descendant(of: words, matching: find.byType(RichText)),
        );
        expect(text.didExceedMaxLines, isFalse);
        if (desktop && scale == 3) {
          final before = tester.getTopLeft(words).dy;
          await pressKey(tester, LogicalKeyboardKey.pageDown);
          await tester.pumpAndSettle();
          expect(tester.getTopLeft(words).dy, lessThan(before));
        }
        await Scrollable.ensureVisible(tester.element(words), alignment: 1);
        await tester.pumpAndSettle();
        expect(words.hitTestable(at: const Alignment(0, 0.99)), findsOneWidget);
        await pressKey(tester, LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(typingIn(tester), ['#general']);
        await click(tester, byId('review-drafts'));
        await tester.pumpAndSettle();
        checkFit(tester, 'recovered draft');
        final draft = find.descendant(
          of: byId('dialog'),
          matching: find.text('private'),
        );
        await tester.ensureVisible(draft);
        await tester.pumpAndSettle();
        expect(draft.hitTestable(), findsOneWidget);
        await tester.tap(byHint('Close'));
        await tester.pumpAndSettle();
        expect(typingIn(tester), ['#general']);
        tester.testTextInput.enterText('unsent and kept');
        await tester.pump();
        expect(store.state.conv('#general').draft, 'unsent and kept');
      },
      variant: TargetPlatformVariant({
        TargetPlatform.android,
        TargetPlatform.iOS,
        TargetPlatform.linux,
      }),
    );

    testWidgets(
      'paired header at 320px and ${scale}x text keeps the name '
      'and touch targets',
      (tester) async {
        tester.platformDispatcher.textScaleFactorTestValue = scale;
        addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
        final store = await pumpApp(
          tester,
          size: const Size(320, 480),
          core: SharedPeer(size: SharedSize.empty),
        );
        store.dispatch(const SelectChat('#dev', beside: true));
        store.dispatch(const FocusItem('#dev'));
        await tester.pumpAndSettle();
        checkTitle(tester, '#dev');
        expect(byHint('Conversations').hitTestable(), findsOneWidget);
        expect(byId('attach:#dev').hitTestable(), findsOneWidget);
        await tester.enterText(composer('#dev'), 'x');
        await tester.pumpAndSettle();
        checkFit(tester, 'paired #dev beside #general');
        for (final button in tester.widgetList<IconButton>(
          find.descendant(of: pane('#dev'), matching: find.byType(IconButton)),
        )) {
          final size = tester.getSize(find.byWidget(button));
          expect(
            size.shortestSide,
            greaterThanOrEqualTo(48),
            reason: button.icon.toString(),
          );
        }
        for (final id in ['attach:#dev', 'send:#dev']) {
          final size = tester.getSize(byId(id));
          expect(size.shortestSide, greaterThanOrEqualTo(48));
          expect(
            byId(id).hitTestable(at: const Alignment(0, -0.99)),
            findsOneWidget,
          );
          expect(
            byId(id).hitTestable(at: const Alignment(0, 0.99)),
            findsOneWidget,
          );
        }
        final more = byId('pane-actions:#dev');
        expect(tester.getSize(more).shortestSide, greaterThanOrEqualTo(48));
        await click(tester, more);
        await tester.pumpAndSettle();
        checkFit(tester, 'phone menu');
        for (final (name, id) in [
          ('Search in conversation', null),
          ('Open beside', null),
          ('Overview', null),
          ('Calendar', 'calendar:#dev'),
          ('Shared files', 'files:#dev'),
          ('Watch together', 'watch-open:#dev'),
          ('Close #dev', null),
        ]) {
          if (byHint(name).evaluate().isNotEmpty ||
              byHint(name).evaluate().isNotEmpty) {
            continue;
          }
          final item = find.text(name);
          await tester.ensureVisible(item);
          await tester.pumpAndSettle();
          expect(item.hitTestable(), findsOneWidget, reason: name);
          if (id != null) {
            final data = tester.getSemantics(byId(id)).getSemanticsData();
            expect(data.identifier, id);
            expect(data.hasAction(SemanticsAction.tap), isTrue, reason: name);
            expect(
              data.flagsCollection.isFocused,
              isNot(Tristate.none),
              reason: name,
            );
          }
          expect(
            tester
                .getSize(
                  find.ancestor(of: item, matching: find.byType(InkWell)),
                )
                .shortestSide,
            greaterThanOrEqualTo(48),
          );
        }
        expect(find.textContaining('Stack under'), findsNothing);
        expect(find.text('Move to its own column'), findsNothing);
        await pressKey(tester, LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
        expect(typingIn(tester), ['#dev']);
        await tester.tap(byId('send:#dev'));
        await tester.pumpAndSettle();
        expect(store.state.conv('#dev').draft, isEmpty);
        expect(store.state.rowsOf('#dev').single.text, 'x');
      },
      variant: TargetPlatformVariant({
        TargetPlatform.android,
        TargetPlatform.iOS,
      }),
    );
  }

  testWidgets('edge and Overview controls scale with the reading text', (
    tester,
  ) async {
    final store = await scaled(tester, 3, const Size(1280, 680));
    store.dispatch(const SelectChat('#dev', beside: true));
    store.dispatch(const SelectChat('#music', beside: true));
    await tester.pumpAndSettle();
    expect(byId('peek:#dev'), findsOneWidget);
    checkFit(tester, 'scaled edge');
    await tester.tap(byId('overview'));
    await tester.pumpAndSettle();
    checkFit(tester, 'scaled Overview');
    tester.view.physicalSize = const Size(320, 480);
    await tester.pumpAndSettle();
    checkFit(tester, 'scaled narrow Overview');
  });

  testWidgets('both arrangement commands and the title fit the narrowest '
      'split at 3x text', (tester) async {
    tester.platformDispatcher.textScaleFactorTestValue = 3;
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    final store = await pumpApp(
      tester,
      size: const Size(956, 800),
      core: SharedPeer(),
    );
    store.dispatch(const SelectChat('#dev', beside: true));
    store.dispatch(const FocusItem('#dev'));
    store.dispatch(const SelectChat('@mira', beside: true));
    store.dispatch(const Consume());
    await tester.pumpAndSettle();
    await tester.enterText(composer('#dev'), 'draft');
    expect(find.byType(PaneView), findsNWidgets(2));
    checkTitle(tester, '#dev');
    checkFit(tester, 'split header');
    const more = 'pane-actions:#dev';
    // A browser moves focus to the button before sending the click.
    await clickButton(tester, more);
    await tester.pumpAndSettle();
    expect(typingIn(tester), isEmpty);
    await tester.tapAt(const Offset(4, 4));
    await tester.pumpAndSettle();
    expect(typingIn(tester), ['#dev']);
    // With the keyboard, dismissal returns to the invoking button.
    await tabTo(tester, more);
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(find.text('Stack under #general'), findsOneWidget);
    expect(find.text('Move to its own column'), findsOneWidget);
    await pressKey(tester, LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(focusedId(), more);
    // Reach the command by keyboard, even below the fold. Moving the
    // column keeps its draft and the active item.
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    final expel = find.text('Move to its own column');
    final entries = find.byType(PopupMenuItem<void>).evaluate().length;
    for (var i = 0; i < entries; i++) {
      if (Focus.of(tester.element(expel)).hasPrimaryFocus) break;
      await pressKey(tester, LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
    }
    expect(Focus.of(tester.element(expel)).hasPrimaryFocus, isTrue);
    expect(expel.hitTestable(), findsOneWidget);
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.activeSpace.columns, hasLength(3));
    await clickButton(tester, more);
    await tester.pumpAndSettle();
    final stack = find.text('Stack under @mira');
    await tester.ensureVisible(stack);
    await tester.pumpAndSettle();
    await click(tester, stack);
    await tester.pumpAndSettle();
    expect(store.state.activeSpace.columns, hasLength(2));
    expect(typingIn(tester), ['#dev']);
    expect(store.state.conv('#dev').draft, 'draft');
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  // Do not rely on drawing both extremes together. These paths include
  // the agenda, both editors, the folder chooser and the full listing.
  for (final screen in const [
    SharedScreen.eventEditor,
    SharedScreen.reply,
    SharedScreen.listingReview,
    SharedScreen.shareReview,
  ]) {
    testWidgets('${screen.name} fits at 320px and 3x text', (tester) async {
      tester.platformDispatcher.textScaleFactorTestValue = 3;
      addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
      // The saved event is covered by shared_results_scale_test. Here
      // exercise the inline refusal with the form still on screen.
      final peer = SharedPeer(
        size: SharedSize.large,
        acceptWrites: screen != SharedScreen.eventEditor,
      );
      final store = await pumpApp(
        tester,
        size: const Size(320, 480),
        core: peer,
      );
      store.dispatch(const SelectChat('#dev'));
      await screen.visit(
        tester,
        '#dev',
        peer: peer,
        title: longWord,
        allDay: true,
        check: (step) => checkFit(tester, step),
      );
    });
  }

  testWidgets('at any text size, in any window, no text is cut and nothing '
      'overflows', (tester) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    var run = 0;
    await checkProperty((tc) async {
      final scale = tc.draw(integers(min: 8, max: 30)) / 10;
      final size = Size(
        tc.draw(integers(min: 320, max: 1600)).toDouble(),
        tc.draw(integers(min: 480, max: 1200)).toDouble(),
      );
      final beside = tc.draw(integers(min: 0, max: 2));
      final stack = tc.draw(booleans());
      final cover = tc.draw(booleans(p: 0.35))
          ? tc.draw(sampled(SharedScreen.values))
          : tc.draw(
              sampled(const [
                null,
                'picker',
                'overview',
                'list',
                'account',
                'room',
              ]),
            );
      final peer = cover is SharedScreen
          ? SharedPeer(
              size: tc.draw(
                sampled(SharedSize.values.where(cover.available).toList()),
              ),
              acceptWrites: tc.draw(booleans()),
            )
          : null;
      final long = tc.draw(sampled(const [null, longLink, longWord]));
      final why =
          'scale $scale, $size, $beside beside, stack $stack, $cover, '
          '$long';
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      final store = await pumpApp(
        tester,
        core: peer,
        size: size,
        key: run++,
        disposeAtEnd: false,
      );
      try {
        for (final chat in const ['#dev', '@mira'].take(beside)) {
          store.dispatch(SelectChat(chat, beside: true));
          if (stack) store.dispatch(const Consume());
        }
        if (cover is SharedScreen) store.dispatch(const SelectChat('#dev'));
        final chat = store.state.activeChat!;
        say(store, chat, 'm0', 'short');
        say(store, chat, 'm1', 'see https://example.org/ and `code` too');
        say(store, chat, 'm2', 'a reply', reply: 'm0');
        store.dispatch(ToggleReaction(chat, 'm0', '👍'));
        store.dispatch(DraftChanged(chat, 'a draft', 7, 7));
        if (long != null) {
          say(store, chat, 'm3', 'see $long here');
          say(store, chat, 'm4', long, reply: 'm3');
          store.dispatch(
            Inject(previewOf(chat, 'm4', LinkPreview(long, long, long))),
          );
          store.dispatch(DraftChanged(chat, long, 0, 0));
        }
        store.dispatch(const ToggleGroup(archived: false));
        await tester.pump();
        await tester.pump();
        switch (cover) {
          case 'picker':
            store.dispatch(const OpenPicker());
          case 'overview':
            store.dispatch(const OpenOverview());
          case 'list':
            store.dispatch(const DrawerChanged(true));
          case final SharedScreen screen:
            await screen.visit(
              tester,
              chat,
              peer: peer!,
              allDay: tc.draw(booleans()),
              title: long == longWord ? longWord : 'The long way home',
              check: (step) => checkFit(tester, '$why: $step'),
            );
          case 'account':
            store.dispatch(const OpenAccount());
          case 'room':
            store.watching(PanelOpened(chat));
        }
        await tester.pump();
        await tester.pump(const Duration(seconds: 1));
        expect(tester.takeException(), isNull, reason: why);
        expect(cutText(tester), isEmpty, reason: why);
        expect(spilled(tester), isEmpty, reason: why);
        expect(wrongIcons(tester), isEmpty, reason: why);
        // A link too long to show whole can still be read whole.
        if (long == longLink && msg(chat, 'm3').evaluate().isNotEmpty) {
          expect(
            find.descendant(of: msg(chat, 'm3'), matching: byHint(longLink)),
            findsOneWidget,
            reason: why,
          );
        }
      } finally {
        store.dispatch(const Escape());
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    });
  });

  testWidgets('at text scale 3.0 in a window 320 wide the watch room '
      'leaves the composer usable', (tester) async {
    final store = await scaled(tester, 3.0, const Size(320, 640));
    store.dispatch(const DrawerChanged(true));
    await tester.pump();
    expect(byId('account'), findsOneWidget);
    expect(byId('watch-open'), findsOneWidget);
    expect(wrongIcons(tester), isEmpty);
    await tester.tap(byId('watch-open'));
    await tester.pump();
    await tester.pump();
    expect(byId('watch'), findsOneWidget);
    expect(wrongIcons(tester), isEmpty);
    final choice = tester.getRect(byId('watch-title:collection%3A19'));
    final title = tester.getRect(find.text('Night train'));
    final duration = tester.getRect(find.text('1:30:00'));
    expect(title.width, greaterThan(0));
    expect(choice.expandToInclude(title), choice);
    expect(choice.expandToInclude(duration), choice);
    expect(title.overlaps(duration), isFalse);
    store.watching(TitleChosen(mediaCollection.first.id));
    store.watching(const ActionPressed('host', nowMs: 0));
    await tester.pump();
    await tester.pump();
    expect(byId('watch-surface'), findsOneWidget);
    expect(byId('watch-chip'), findsNothing);
    expect(wrongIcons(tester), isEmpty);
    expect(cutText(tester), isEmpty);
    checkReach(tester, 'watch', 'hosting');
    expect(typingIn(tester), ['#general']);
    tester.testTextInput.enterText('still here');
    await tester.pump();
    expect(store.state.conv('#general').draft, 'still here');
    expect(tester.takeException(), isNull);
  });

  testWidgets('in a short window with large text the watch room scrolls to '
      'all of its controls', (tester) async {
    final store = await scaled(tester, 3.0, const Size(320, 480));
    store.watching(const PanelOpened('#general'));
    await tester.pump();
    await tester.pump();
    checkFit(tester, 'choosing');
    checkReach(tester, 'watch', 'choosing');
    final title = byId('watch-title:collection%3A19');
    await tester.ensureVisible(title);
    await tester.pump();
    expect(title.hitTestable(), findsOneWidget);
    store.watching(TitleChosen(mediaCollection.first.id));
    store.watching(const ActionPressed('host', nowMs: 0));
    await tester.pump();
    await tester.pump();
    checkFit(tester, 'hosting');
    checkReach(tester, 'watch', 'hosting');
  });

  testWidgets('resizing icons keeps the keyboard on the button, then '
      'returns it to the draft when the room closes', (tester) async {
    const chat = '#general';
    final store = await scaled(tester, 0.8, const Size(1280, 1000));
    await tester.enterText(composer(chat), 'a draft');
    store.dispatch(Inject(Command.watchOffer(chat)));
    await tester.pump();
    await tester.pump();
    expect(byId('watch-invite:$chat'), findsOneWidget);
    expect(wrongIcons(tester), isEmpty);
    await tabTo(tester, 'watch-open:$chat');
    for (final scale in [1.0, 1.3, 2.0]) {
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      await tester.pump();
      await tester.pump();
      expect(focusedId(), 'watch-open:$chat');
      expect(lineOf(tester), closeTo(lineHeight * scale, 1));
      expect(wrongIcons(tester), isEmpty);
      expect(clickedWithoutFocus(tester), isEmpty);
      final growth = (lineOf(tester) / lineHeight).clamp(1.0, 1.5);
      for (final (id, base) in [
        ('watch-open', const Size.square(24)),
        ('watch-open:$chat', const Size.square(32)),
        ('attach:$chat', const Size.square(36)),
        ('emoji:$chat', const Size.square(36)),
        ('send:$chat', const Size.square(36)),
      ]) {
        final size = tester.getSize(byId(id));
        expect(size.width, moreOrLessEquals(base.width * growth), reason: id);
        expect(size.height, moreOrLessEquals(base.height * growth), reason: id);
        expect(focusActions(tester, id), 1, reason: id);
      }
    }
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    await tabTo(tester, 'watch-action:join');
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    expect(byId('watch-chip'), findsNothing);
    expect(byId('watch-surface'), findsOneWidget);
    expect(wrongIcons(tester), isEmpty);
    expect(tester.getSize(byId('watch-action:close')), const Size.square(48));
    await tabTo(tester, 'watch-action:close');
    await pressKey(tester, LogicalKeyboardKey.enter);
    await tester.pump();
    expect(byId('watch'), findsNothing);
    expect(typingIn(tester), [chat]);
    expect(store.state.conv(chat).draft, 'a draft');
    tester.testTextInput.enterText('a draft kept');
    await tester.pump();
    expect(store.state.conv(chat).draft, 'a draft kept');
  }, variant: TargetPlatformVariant.only(TargetPlatform.linux));

  testWidgets(
    'a narrow desktop composer keeps a compact attachment target',
    (tester) async {
      await scaled(tester, 1.0, const Size(320, 640));
      expect(byId('emoji:#general'), findsNothing);
      expect(tester.getSize(byId('attach:#general')), const Size(24, 36));
      expect(focusActions(tester, 'attach:#general'), 1);
      expect(tester.getSize(byId('send:#general')), const Size.square(36));
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  testWidgets(
    'small text still leaves six lines between touch targets',
    (tester) async {
      final store = await scaled(tester, 0.8, const Size(1280, 800));
      store.dispatch(const SelectChat('#dev'));
      store.dispatch(const SelectChat('@mira', beside: true));
      store.dispatch(const Consume());
      await tester.pumpAndSettle();
      final strip =
          tester.getSize(pane('#dev')).height +
          tester.getSize(pane('@mira')).height +
          tester.getSize(find.byType(StackDivider)).height;
      // Each item needs six 20dp lines, a 48dp header target above a
      // hairline, scaled log padding and a divider. The shared input
      // is already outside the measured strip.
      final needed =
          2 * (6 * 20 + 49 + (logPadding + StackDivider.height) * .8);
      tester.view.physicalSize = Size(1280, 800 - strip + needed);
      store.dispatch(const FocusItem('@mira'));
      for (var i = 0; i < 6; i++) {
        say(store, '@mira', 'm$i', 'line $i');
      }
      await tester.pumpAndSettle();
      final view = tester.getRect(log('@mira'));
      for (var i = 0; i < 6; i++) {
        final row = tester.getRect(msg('@mira', 'm$i'));
        expect(row.intersect(view), row);
      }
      expect(
        tester.getSize(byId('send:@mira')).shortestSide,
        greaterThanOrEqualTo(48),
      );
      tester.view.physicalSize = Size(1280, 800 - strip + needed - 1);
      await tester.pumpAndSettle();
      expect(find.byType(PaneView), findsOneWidget);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.android),
  );

  for (final scale in const [1.3, 2.0]) {
    testWidgets('at text scale $scale a stacked item with six lines shows '
        'six one-line messages, and its chrome is the rest of its box', (
      tester,
    ) async {
      const each = minItemLines;
      final store = await stackOf(tester, scale, const [
        '@mira',
      ], lines: 2 * (each + itemChromeLines));
      // A line is as high as the scaled text, give or take the pixel
      // text is laid out to, and the model counts the window in those.
      final line = lineOf(tester);
      expect(line, closeTo(lineHeight * scale, 1));
      expect(store.state.lines, 2 * each + itemChromeLines);
      expect(store.state.heights(store.state.activeSpace.column!), [
        each,
        each,
      ]);
      for (final chat in const ['#dev', '@mira']) {
        for (var i = 0; i < each; i++) {
          say(store, chat, 'm$i', 'line $i');
        }
      }
      await tester.pump();
      await tester.pump();
      await tester.pump();
      for (final chat in const ['#dev', '@mira']) {
        final view = tester.getRect(log(chat));
        final rows = [
          for (var i = 0; i < each; i++) tester.getRect(msg(chat, 'm$i')),
        ];
        for (final (i, row) in rows.indexed) {
          expect(row.height, moreOrLessEquals(line), reason: '$chat $i');
          if (i > 0) {
            expect(
              row.top,
              moreOrLessEquals(rows[i - 1].bottom),
              reason: '$chat $i',
            );
          }
          expect(row.top, greaterThanOrEqualTo(view.top - 0.01));
          expect(row.bottom, lessThanOrEqualTo(view.bottom + 0.01));
        }
      }
      final divider = tester.getSize(find.byType(StackDivider)).height;
      expect(
        tester.getSize(pane('@mira')).height + divider,
        moreOrLessEquals((each + itemChromeLines) * line),
      );
      expect(
        tester.getSize(log('@mira')).height,
        moreOrLessEquals(each * line + logPadding * line / lineHeight),
      );
      expect(tester.takeException(), isNull);
    });

    testWidgets('at text scale $scale three items stack from the height that '
        'gives each six scaled lines, and fold a pixel below it', (
      tester,
    ) async {
      const lines = 3 * minItemLines + 3 * itemChromeLines;
      final store = await stackOf(tester, scale, const [
        '@mira',
        '#music',
      ], lines: lines);
      expect(store.state.heights(store.state.activeSpace.column!), [6, 6, 6]);
      expect(find.byType(PaneView), findsNWidgets(3));
      final size = tester.view.physicalSize;
      tester.view.physicalSize = Size(size.width, size.height - 1);
      await tester.pump();
      await tester.pump();
      expect(find.byType(PaneView), findsOneWidget);
      expect(find.text('1/3'), findsOneWidget);
      expect(tester.takeException(), isNull);
    });
  }

  for (final (scale, size) in const [
    (1.0, Size(360, 740)),
    (1.3, Size(360, 740)),
    (2.0, Size(360, 740)),
    (2.0, Size(1280, 800)),
  ]) {
    testWidgets('at text scale $scale in a window of $size rows are whole '
        'lines one under another, and nothing overflows', (tester) async {
      final store = await scaled(tester, scale, size);
      final line = lineOf(tester);
      expect(line, closeTo(lineHeight * scale, 1));
      final chat = store.state.activeChat!;
      for (var i = 0; i < 2; i++) {
        say(store, chat, 'm$i', 'l$i');
      }
      // Short enough to stay on screen with the others at any of these
      // sizes, long enough to wrap in the narrow ones.
      say(store, chat, 'long', 'ab cd ef gh ij');
      await tester.enterText(composer(chat), 'a draft');
      await tester.pump();
      await tester.pump();
      final rows = [
        for (final id in const ['m0', 'm1', 'long'])
          tester.getRect(msg(chat, id)),
      ];
      for (final (i, row) in rows.indexed) {
        final lines = row.height / line;
        expect(lines, moreOrLessEquals(lines.roundToDouble()), reason: '$i');
        if (i < 2) expect(lines, moreOrLessEquals(1), reason: 'row $i');
        if (i > 0) {
          expect(row.top, moreOrLessEquals(rows[i - 1].bottom), reason: '$i');
        }
      }
      if (size.width < 400) expect(rows.last.height, greaterThan(line));
      // The shared input is below the log and stays in the window.
      final within = tester.getRect(pane(chat));
      for (final control in ['destination', 'compose', 'send']) {
        final rect = tester.getRect(byId('$control:$chat'));
        expect(rect.left, greaterThanOrEqualTo(within.left));
        expect(rect.right, lessThanOrEqualTo(within.right));
        expect(rect.top, greaterThanOrEqualTo(within.bottom));
        expect(rect.bottom, lessThanOrEqualTo(size.height));
      }
      expect(tester.takeException(), isNull);
    });
  }

  // What a shared file adds to the log is lines of it too, at any size.
  for (final (scale, size) in const [
    (1.0, Size(1280, 800)),
    (1.3, Size(360, 740)),
    (2.0, Size(360, 740)),
    (2.0, Size(1280, 800)),
    (3.0, Size(320, 640)),
  ]) {
    testWidgets('at text scale $scale in a window of $size a file\'s card is '
        'whole lines, and nothing on it is cut', (tester) async {
      final store = await scaled(tester, scale, size);
      store.dispatch(const SelectChat('#dev'));
      await tester.pump();
      await tester.pump();
      final line = lineOf(tester);
      const key = '#dev:mira:case';
      final card = byId('file:$key');
      Future<void> sim(Command command) async {
        store.dispatch(Inject(command));
        await tester.pumpAndSettle();
      }

      // Each state of the card, with the lines it then has: its name,
      // what is said of it, the progress, the buttons, and one around.
      Future<void> check(String what, {required bool progress}) async {
        await tester.pumpAndSettle();
        expect(wrongIcons(tester), isEmpty, reason: what);
        final row = tester.getRect(
          find.ancestor(of: card, matching: find.byType(MessageLine)),
        );
        final lines = row.height / line;
        expect(lines, moreOrLessEquals(lines.roundToDouble()), reason: what);
        final box = tester.getRect(card);
        final within = tester.getRect(pane('#dev'));
        expect(box.left, greaterThanOrEqualTo(within.left), reason: what);
        expect(box.right, lessThanOrEqualTo(within.right), reason: what);
        // No text is cut: each is as high as it lays out, in whole
        // lines, and inside the card.
        final texts = find.descendant(of: card, matching: find.byType(Text));
        expect(texts, findsAtLeastNWidgets(3), reason: what);
        for (final e in texts.evaluate()) {
          final text = find.byElementPredicate((x) => x == e);
          final rect = tester.getRect(text);
          final paragraph = tester.renderObject<RenderParagraph>(
            find.descendant(of: text, matching: find.byType(RichText)),
          );
          final why = '$what: ${paragraph.text.toPlainText()}';
          expect(
            rect.height,
            greaterThanOrEqualTo(
              paragraph.getMaxIntrinsicHeight(rect.width) - 0.01,
            ),
            reason: why,
          );
          expect(rect.top, greaterThanOrEqualTo(box.top), reason: why);
          expect(rect.bottom, lessThanOrEqualTo(box.bottom), reason: why);
          expect(rect.left, greaterThanOrEqualTo(box.left), reason: why);
          expect(rect.right, lessThanOrEqualTo(box.right), reason: why);
        }
        // A button is a line high and holds its words.
        final buttons = find.descendant(
          of: card,
          matching: find.byType(TextButton),
        );
        expect(buttons, findsWidgets, reason: what);
        for (final e in buttons.evaluate()) {
          final button = find.byElementPredicate((x) => x == e);
          final rect = tester.getRect(button);
          final lines = rect.height / line;
          expect(lines, moreOrLessEquals(lines.roundToDouble()), reason: what);
          if (size.width > 1000) expect(lines, moreOrLessEquals(1));
          final words = tester.getRect(
            find.descendant(of: button, matching: find.byType(Text)),
          );
          expect(words.top, greaterThanOrEqualTo(rect.top), reason: what);
          expect(words.bottom, lessThanOrEqualTo(rect.bottom), reason: what);
          expect(words.left, greaterThanOrEqualTo(rect.left), reason: what);
          expect(words.right, lessThanOrEqualTo(rect.right), reason: what);
        }
        final bar = byId('file-progress:$key');
        expect(bar, progress ? findsOneWidget : findsNothing, reason: what);
        if (progress) {
          expect(tester.getSize(bar).height, moreOrLessEquals(line));
          expect(
            tester.getSize(find.byType(LinearProgressIndicator)).height,
            moreOrLessEquals(4 * line / lineHeight),
          );
        }
        expect(tester.takeException(), isNull, reason: what);
      }

      await sim(Command.fileOffer(ts: 1));
      await check('offered', progress: false);
      if (size.width > 1000) {
        // Name, status, button and the line around them.
        expect(tester.getRect(card).height, moreOrLessEquals(4 * line));
        if (scale == 1) {
          final post = find.ancestor(
            of: card,
            matching: find.byType(MessageLine),
          );
          final nick = tester.getRect(
            find.descendant(of: post, matching: find.text('<mira>')),
          );
          final title = tester.getRect(
            find.descendant(of: card, matching: find.byType(Text)).first,
          );
          expect(title.left, greaterThan(nick.right));
          expect(title.center.dy, moreOrLessEquals(nick.center.dy, epsilon: 1));
        }
      }
      store.dispatch(const FileAct(sample, 'download'));
      await sim(Command.fileProgress(bytes: 8 * 1024 * 1024));
      await check('on its way', progress: true);
      if (size.width > 1000) {
        expect(tester.getRect(card).height, moreOrLessEquals(5 * line));
      }
      await sim(Command.fileSource(reachable: false));
      await check('its source gone', progress: true);
      await sim(Command.fileSource(reachable: true));
      await sim(Command.fileProgress(bytes: 24 * 1024 * 1024));
      await check('on this device', progress: false);
      // A file of one's own, and what is said of its copy.
      await sim(
        Command.fileOffer(
          sender: 'will',
          id: 'notes',
          filename: 'notes.zip',
          ts: 2,
        ),
      );
      store.dispatch(
        const FileAct((chat: '#dev', sender: 'will', id: 'notes'), 'approve'),
      );
      await sim(Command.fileRecorder('policy', chat: '#dev', id: 'notes'));
      await tester.pumpAndSettle();
      final own = tester.getRect(byId('file:#dev:will:notes'));
      expect(
        own.height / line,
        moreOrLessEquals((own.height / line).roundToDouble()),
      );
      expect(tester.takeException(), isNull);
    });

    testWidgets('at text scale $scale in a window of $size the account '
        'screen and the dialogs of a file show all they have', (tester) async {
      final store = await scaled(tester, scale, size);
      store.dispatch(const SelectChat('#dev'));
      await tester.pump();
      await tester.pump();
      // All of a dialog is in the window, and each thing named in it
      // can be brought into view whole, its words inside it.
      Future<void> check(String what, List<String> ids) async {
        await tester.pumpAndSettle();
        expect(wrongIcons(tester), isEmpty, reason: what);
        final window = Offset.zero & tester.view.physicalSize;
        final dialog = tester.getRect(byId('dialog'));
        expect(window.expandToInclude(dialog), window, reason: what);
        for (final id in ids) {
          await tester.ensureVisible(byId(id));
          await tester.pumpAndSettle();
          final rect = tester.getRect(byId(id));
          final why = '$what: $id';
          expect(rect.left, greaterThanOrEqualTo(dialog.left), reason: why);
          expect(rect.right, lessThanOrEqualTo(dialog.right), reason: why);
          expect(rect.top, greaterThanOrEqualTo(dialog.top), reason: why);
          for (final e
              in find
                  .descendant(of: byId(id), matching: find.byType(Text))
                  .evaluate()) {
            final text = find.byElementPredicate((x) => x == e);
            final words = tester.getRect(text);
            expect(rect.expandToInclude(words), rect, reason: why);
            // Words beside a button are not squeezed into a column:
            // they wrap only where they have half the dialog.
            final paragraph = tester.renderObject<RenderParagraph>(
              find.descendant(of: text, matching: find.byType(RichText)),
            );
            final wanted = paragraph.getMaxIntrinsicWidth(double.infinity);
            expect(
              paragraph.size.width,
              greaterThanOrEqualTo(min(wanted, dialog.width / 2) - 0.01),
              reason: '$why: ${paragraph.text.toPlainText()}',
            );
          }
        }
        expect(tester.takeException(), isNull, reason: what);
      }

      Future<void> press(String id) async {
        await tester.ensureVisible(byId(id));
        await tester.pumpAndSettle();
        await tester.tap(byId(id));
        await tester.pumpAndSettle();
      }

      store.dispatch(const OpenAccount());
      await check('not registered', ['account-begin', 'account-check']);
      await press('account-begin');
      await check('a code asked for', [
        'account-code',
        'account-submit',
        'account-begin',
        'account-check',
        'sim:account-confirm',
        'sim:account-error',
      ]);
      store.dispatch(Inject(Command.accountError('rate_limited')));
      await press('account-check');
      await check('a failure said', ['account-error', 'account-dismiss']);
      store.dispatch(const Escape());
      await tester.pumpAndSettle();

      store.dispatch(Inject(Command.fileOffer(ts: 1)));
      await tester.pumpAndSettle();
      store.dispatch(const ShowFiles('#dev'));
      await check('the files shared', [
        'shared-file:#dev:mira:case',
        'file-view:#dev:mira:case',
      ]);
      store.dispatch(const Escape());
      store.dispatch(const FileAct(sample, 'download'));
      store.dispatch(Inject(Command.fileProgress(bytes: 24 * 1024 * 1024)));
      await tester.pumpAndSettle();
      store.dispatch(const FileAct(sample, 'verify'));
      await check('nothing to check', []);
      expect(store.state.dialog, isA<FileDemoDialog>());
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('a link in a message is written as large as the words '
      'around it at any text size', (tester) async {
    addTearDown(tester.platformDispatcher.clearTextScaleFactorTestValue);
    var run = 0;
    await checkProperty((tc) async {
      final scale = tc.draw(integers(min: 8, max: 30)) / 10;
      tester.platformDispatcher.textScaleFactorTestValue = scale;
      final store = await pumpApp(
        tester,
        size: const Size(1600, 900),
        key: 'link ${run++}',
        disposeAtEnd: false,
      );
      try {
        // Twenty characters each, in a font whose characters are all
        // as wide as each other.
        const link = 'https://example.org/';
        const words = 'aaaaaaaaaaaaaaaaaaaa';
        say(store, '#general', 'm0', link);
        say(store, '#general', 'm1', words);
        await tester.pump();
        await tester.pump();
        final written = tester.getSize(find.text(words, findRichText: true));
        final linked = tester.getRect(find.text(link));
        // But for the whole pixels a line of its own is laid out in.
        expect(
          linked.width,
          moreOrLessEquals(written.width, epsilon: written.width / 50),
          reason: 'scale $scale',
        );
        expect(
          linked.height,
          lessThanOrEqualTo(written.height),
          reason: 'scale $scale',
        );
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    });
  });
}
