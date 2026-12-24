// Random interaction with the real widgets: whatever a person does with
// the mouse, the keyboard and the window, the screen keeps showing what
// the model says and the model keeps its invariants.

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart' hide text;
import 'package:lalia/core/links.dart';
import 'package:lalia/core/protocol.dart' show Doc, Snapshot;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/account.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/commands.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/invariants.dart';
import 'support/room.dart';
import 'support/shared_peer.dart';
import 'support/shared_screens.dart';

const sizes = [
  Size(1280, 800),
  Size(940, 700),
  Size(700, 600),
  Size(1500, 500),
  Size(1600, 1100),
  Size(320, 640),
];
const chats = [
  '#general',
  '#dev',
  '@mira',
  '@noah',
  '#woodworking',
  '#trading',
];

/// Shared notes, by the chat each belongs to.
const notes = ['#dev', '@mira', '#trading'];
const texts = ['hi', 'two words', '  ', 'On my way ❤️ 👍🏽 – ok…', ''];
const invalidCommands = ['/query missing', '/msg missing private'];
const digits = [
  LogicalKeyboardKey.digit0, LogicalKeyboardKey.digit1, //
  LogicalKeyboardKey.digit2, LogicalKeyboardKey.digit3,
  LogicalKeyboardKey.digit7, LogicalKeyboardKey.digit9,
];
const tooltips = [
  'Overview',
  'Quick switcher',
  'Search in conversation',
  'Open beside',
  'Close',
  'Stack under',
  'Move to its own column',
  'Show preview',
  'Show source',
];
const names = ['Hangout', 'Meetup prep', 'a ', ''];
const sims = [
  'online',
  'dm',
  'hidden',
  'two',
  'link',
  'react',
  'timeout',
  'confirm',
  'history',
  'file',
  'file-step',
  'file-finish',
  'file-lost',
  'file-back',
  'file-share',
  'file-kept-step',
  'file-kept',
  'file-refused',
  // W03: the other viewer and the stream.
  'watch-offer', 'watch-offer', 'watch-join', 'watch-leave', //
  'watch-request', 'watch-grant', 'watch-drop', 'watch-end', 'watch-finish',
  'watch-advance', 'watch-escape', 'watch-stall', 'watch-ready',
  'note',
];

/// Lets a menu finish opening or closing.  Not `pumpAndSettle`: while a
/// watch room plays, its playhead asks for every frame, and so nothing
/// ever settles.
Future<void> settle(WidgetTester tester) async {
  for (var i = 0; i < 8; i++) {
    await tester.pump(const Duration(milliseconds: 100));
  }
}

void checkInteraction(WidgetTester tester, Store store, String why) {
  checkInvariants(store.state, why);
  checkScreen(tester, store.state, why);
  // A button must take focus or let a browser click through. Only a
  // barrier that dismisses what holds the keyboard is exempt.
  final picking =
      find.byType(DatePickerDialog).evaluate().isNotEmpty ||
      find.byType(TimePickerDialog).evaluate().isNotEmpty;
  bool control(String id) =>
      !id.startsWith('Close') &&
      id != 'Dismiss menu' &&
      !(picking && id == 'Dismiss');
  expect(pressedWithoutFocus(tester).where(control), isEmpty, reason: why);
  expect(clickedWithoutFocus(tester).where(control), isEmpty, reason: why);
}

Future<String> visit(
  WidgetTester tester,
  Store store,
  SharedPeer peer,
  SharedScreen screen,
  String exit,
) async {
  final chat = store.state.activeChat!;
  final draft = store.state.conv(chat).draft;
  await screen.visit(
    tester,
    chat,
    peer: peer,
    check: (step) => checkInteraction(tester, store, step),
  );
  expect(store.state.conv(chat).draft, draft);
  switch (exit) {
    case 'stay':
      return 'leave ${screen.name} open';
    case 'Escape':
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    case 'Close':
      await click(
        tester,
        find.descendant(of: byId('dialog'), matching: find.byTooltip('Close')),
      );
    case 'outside':
      await tester.tapAt(const Offset(4, 4));
  }
  await tester.pumpAndSettle();
  final why = '$exit from ${screen.name} in $chat';
  expect(store.state.dialog, isNull, reason: why);
  expect(store.state.conv(chat).draft, draft, reason: why);
  expect(typingGoesTo(tester, chat), isTrue, reason: why);
  // Send input to the current client, without tapping or focusing it.
  tester.testTextInput.enterText('${draft}x');
  await tester.pump();
  expect(store.state.conv(chat).draft, '${draft}x', reason: why);
  return why;
}

/// Performs one random action and returns its description.
Future<String> act(
  WidgetTester tester,
  TestCase tc,
  Store store,
  Set<String> grants,
) async {
  T pick<T>(List<T> xs) => tc.draw(sampled(xs));
  Future<String> tapIfThere(Finder f, String what) async {
    if (f.evaluate().isEmpty) return '$what (absent)';
    await tester.ensureVisible(f.first);
    await tester.pump();
    await click(tester, f.first);
    return what;
  }

  final s = store.state;
  if (store.core case final SharedPeer peer
      when s.chat(s.activeChat ?? '') != null &&
          s.dialog == null &&
          s.finding == null &&
          !s.drawerOpen &&
          s.jump == null &&
          tc.draw(booleans(p: 0.2))) {
    final screens = s.activeChat == '#dev'
        ? SharedScreen.values
        : const [
            SharedScreen.catalog,
            SharedScreen.listingEditor,
            SharedScreen.listingReview,
            SharedScreen.folder,
            SharedScreen.entries,
            SharedScreen.shareReview,
          ];
    final screen = pick(screens.where((s) => s.available(peer.size)).toList());
    return visit(
      tester,
      store,
      peer,
      screen,
      pick(const ['stay', 'Escape', 'Close', 'outside']),
    );
  }
  final action = tc.draw(integers(min: 0, max: 30));
  switch (action) {
    case 0 || 1:
      // A conversation, or now and then a shared note: an item like
      // any other.
      final note = tc.draw(booleans(p: 0.3));
      final chat = note ? pick(notes) : pick(chats);
      final shift = tc.draw(booleans(p: 0.3));
      if (shift) await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      final what = await tapIfThere(
        byId(note ? 'doc:$chat:notes' : 'chat:$chat'),
        'tap ${note ? 'note of ' : ''}$chat',
      );
      if (shift) await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      return '$what shift=$shift';
    case 2 || 3:
      final chat = s.activeChat;
      final typed = pick(texts);
      if (chat == null || s.dialog != null || s.jump != null || s.drawerOpen) {
        return 'type (blocked)';
      }
      // Type through the platform's existing connection. Asking the
      // tester to focus the target first would hide a misplaced key.
      if (s.notes.containsKey(chat) && composer(chat).evaluate().isEmpty) {
        return 'type (no field)';
      }
      final expected = {
        for (final e in s.convs.entries) e.key: e.value.draft,
        for (final e in s.notes.entries) e.key: e.value.text,
        if (s.finding == null &&
            (!s.notes.containsKey(chat) ||
                (s.docAt(chat)?.editable ?? grants.contains(chat))))
          chat: typed,
      };
      tester.testTextInput.enterText(typed);
      await tester.pump();
      if (s.finding != null) expect(store.state.finding?.query, typed);
      expect(
        {
          for (final e in store.state.convs.entries) e.key: e.value.draft,
          for (final e in store.state.notes.entries) e.key: e.value.text,
        },
        expected,
        reason: 'type "$typed" in $chat only',
      );
      return 'type "$typed" in $chat';
    case 4:
      final chat = s.activeChat;
      final before = s.core.rows.length + s.pending.length;
      final submits =
          chat != null &&
          !s.notes.containsKey(chat) &&
          s.finding == null &&
          s.dialog == null &&
          s.jump == null &&
          !s.drawerOpen &&
          s.coreStopped == null &&
          s.conv(chat).draft.trim().isNotEmpty;
      // The only commands left in this fixture are failed requests. A visit
      // to a screen may have typed on after one.
      final sends = submits && parseCommand(s.conv(chat).draft) is PlainText;
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.pump();
      // Repeating Enter on an invalid command must never send its text.
      final after = store.state;
      expect(
        after.core.rows.length + after.pending.length,
        before + (sends ? 1 : 0),
        reason: 'Enter with jump=${s.jump} dialog=${s.dialog}',
      );
      if (submits && !sends) {
        expect(after.dialog, isNull);
        expect(after.conv(chat).composer, s.conv(chat).composer);
        expect(after.conv(chat).commandError, isNotEmpty);
      } else if (sends) {
        expect(after.conv(chat).draft, '', reason: 'Enter');
        expect(
          after.rowsOf(chat).last.text,
          s.conv(chat).draft,
          reason: 'Enter in $chat',
        );
      }
      return 'Enter';
    case 5:
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      if (s.jump == null && s.dialog == null && !s.drawerOpen) {
        final note = s.notes[s.activeChat];
        if (note != null && note.unavailable) {
          expect(store.state.activeChat, note.chat, reason: 'leave note');
        }
      }
      return 'Escape';
    case 6:
      final key = pick(const [
        LogicalKeyboardKey.keyK,
        LogicalKeyboardKey.keyF,
        LogicalKeyboardKey.space, //
      ]);
      await chord(tester, key, control: true);
      return 'Ctrl+${key.keyLabel}';
    case 7:
      final key = pick(const [
        LogicalKeyboardKey.keyJ, LogicalKeyboardKey.keyA, //
        LogicalKeyboardKey.minus, LogicalKeyboardKey.equal,
        LogicalKeyboardKey.slash,
      ]);
      await chord(tester, key, alt: true);
      return 'Alt+${key.keyLabel}';
    case 8:
      final key = pick(const [
        LogicalKeyboardKey.comma, LogicalKeyboardKey.period, //
      ]);
      await chord(tester, key, alt: true, shift: true);
      return 'Alt+Shift+${key.keyLabel}';
    case 9:
      final key = pick(digits);
      final alt = tc.draw(booleans());
      final drafts = {for (final e in s.convs.entries) e.key: e.value.draft};
      await chord(tester, key, alt: alt);
      // A digit pressed as a shortcut never lands in any draft.
      if (alt || s.jump != null) {
        expect(
          {for (final e in store.state.convs.entries) e.key: e.value.draft},
          drafts,
          reason: 'digit',
        );
      }
      return '${alt ? 'Alt+' : ''}${key.keyLabel}';
    case 10:
      if (tc.draw(booleans(p: 0.3))) {
        // A file's card, the list of files and the way back from it.
        final kind = pick(const [
          'file-action:', 'shared-file-action:', 'file-view:', 'files:', //
          'attach:',
        ]);
        final f = find.byWidgetPredicate(
          (w) =>
              w is Semantics &&
              (w.properties.identifier ?? '').startsWith(kind),
        );
        final n = f.evaluate().length;
        if (n == 0) return '$kind (absent)';
        // The button itself, as a browser's click lands on it and not
        // on the name around it.
        return tapIfThere(
          find.descendant(
            of: f.at(tc.draw(integers(min: 0, max: n - 1))),
            matching: find.byType(InkWell),
          ),
          kind,
        );
      }
      return tapIfThere(byId('sim:${pick(sims)}'), 'simulate');
    case 11:
      final name = pick(tooltips);
      final f = name == 'Close' || name == 'Stack under'
          ? find.byWidgetPredicate(
              (w) => w is IconButton && (w.tooltip ?? '').startsWith('$name '),
            )
          : find.byTooltip(name);
      return tapIfThere(f, 'button $name');
    case 12:
      return tc.draw(booleans())
          ? tapIfThere(byId('more'), 'more channels')
          : tapIfThere(find.byTooltip('Conversations'), 'drawer');
    case 13 || 14:
      // N02: stack, unstack, move within the stack and resize; and
      // along the strip.
      final key = pick(const [
        LogicalKeyboardKey.bracketLeft, LogicalKeyboardKey.bracketRight, //
        LogicalKeyboardKey.arrowUp, LogicalKeyboardKey.arrowDown,
        LogicalKeyboardKey.arrowLeft, LogicalKeyboardKey.arrowRight,
      ]);
      final shift = tc.draw(booleans(p: 0.3));
      await chord(tester, key, alt: true, shift: shift);
      return 'Alt+${shift ? 'Shift+' : ''}${key.keyLabel}';
    case 15 || 16:
      // N03: switch space, or take the column along.
      final key = pick(const [
        LogicalKeyboardKey.pageUp, LogicalKeyboardKey.pageDown, //
      ]);
      final shift = tc.draw(booleans());
      await chord(tester, key, alt: true, shift: shift);
      return 'Alt+${shift ? 'Shift+' : ''}${key.keyLabel}';
    case 17:
      final f = find.byType(StackDivider);
      if (f.evaluate().isEmpty) return 'divider (absent)';
      final by = pick(const [-400.0, -60.0, -8.0, 8.0, 60.0, 400.0]);
      await tester.drag(f.first, Offset(0, by), warnIfMissed: false);
      return 'drag divider $by';
    case 18:
      final f = find.bySemanticsIdentifier(RegExp('^(activity|overview):'));
      final n = f.evaluate().length;
      if (n == 0) return 'activity or card (absent)';
      return tapIfThere(
        f.at(tc.draw(integers(min: 0, max: n - 1))),
        'activity or card',
      );
    case 19:
      final f = find.descendant(
        of: find.bySemanticsIdentifier(RegExp('^space-name:')),
        matching: find.byType(TextField),
      );
      if (f.evaluate().isEmpty) return 'name (absent)';
      final name = pick(names);
      final at = tc.draw(integers(min: 0, max: f.evaluate().length - 1));
      await tester.ensureVisible(f.at(at));
      await tester.enterText(f.at(at), name);
      return 'name space ${at + 1} "$name"';
    case 20:
      // The move menu of a column in Overview, and one of its entries.
      final f = find.byTooltip('Move column');
      if (f.evaluate().isEmpty) return 'move (absent)';
      final at = tc.draw(integers(min: 0, max: f.evaluate().length - 1));
      await tester.ensureVisible(f.at(at));
      await tester.pump();
      await tester.tap(f.at(at), warnIfMissed: false);
      await settle(tester);
      final entries = find.byType(PopupMenuItem<int>);
      if (entries.evaluate().isEmpty) return 'move $at (nowhere)';
      final to = tc.draw(integers(min: 0, max: entries.evaluate().length - 1));
      await tester.tap(entries.at(to));
      await settle(tester);
      return 'move column $at to entry $to';
    case 23 || 24 || 25 || 26:
      // W03: anything of the watch room that can be pressed: the ways
      // in, a title, the invitation's and the room's buttons, the chip.
      final f = find.bySemanticsIdentifier(
        RegExp('^watch-(open|title|action|chip)'),
      );
      final n = f.evaluate().length;
      if (n == 0) return 'room (absent)';
      final at = tc.draw(integers(min: 0, max: n - 1));
      final id = tester.getSemantics(f.at(at)).identifier;
      final what = await tapIfThere(f.at(at), 'room $id');
      // The menu of speeds has the keyboard while it is open. Judge what
      // comes after it.
      final speeds = find.byType(PopupMenuItem<void>);
      final count = speeds.evaluate().length;
      if (count == 0) return what;
      // It is still opening, and its entries move.
      await settle(tester);
      final to = tc.draw(integers(min: 0, max: count));
      if (to == count) {
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      } else {
        await tester.tap(speeds.at(to));
      }
      await settle(tester);
      expect(speeds, findsNothing, reason: 'the menu of speeds is closed');
      return to == count ? '$what, Escape' : '$what, speed $to';
    case 21:
      // A wheel turned sideways over the window scrolls the strip.
      final by = pick(const [-stripNotch, stripNotch]);
      final pointer = TestPointer(1, PointerDeviceKind.mouse);
      await tester.sendEventToBinding(
        pointer.hover(tester.getCenter(find.byType(Shell))),
      );
      await tester.sendEventToBinding(pointer.scroll(Offset(by, 0)));
      return 'wheel $by';
    case 22:
      // The account screen: the way to it, what it offers, and a code.
      final id = pick(const [
        'account', 'account', 'account-begin', 'account-begin', //
        'account-check', 'account-cancel', 'account-submit',
        'account-dismiss', 'sim:account-confirm', 'account-code',
      ]);
      if (id == 'account-code') {
        final f = find.descendant(
          of: byId(id),
          matching: find.byType(TextField),
        );
        if (f.evaluate().isEmpty) return 'code (absent)';
        final code = pick(const ['01234567', '7654', '']);
        await tester.enterText(f, code);
        return 'code "$code"';
      }
      final button = find.descendant(
        of: byId(id),
        matching: find.byType(InkWell),
      );
      // One that is off takes no click, in a browser or here.
      final on = button.evaluate().any(
        (e) => switch (e.widget) {
          InkWell(:final onTap) => onTap != null,
          _ => false,
        },
      );
      if (!on) return '$id (absent or off)';
      await tester.ensureVisible(button);
      await tester.pump();
      await click(tester, button);
      await settle(tester);
      return id;
    case 27:
      // Draw a disappearance even in a story that has not yet visited
      // a note. Take a real revision so the next core answer can restore it.
      if (s.dialog != null || s.drawerOpen || s.jump != null) {
        return 'vanish (covered)';
      }
      final doc = s.docAt(s.activeChat ?? '') ?? pick<Doc>(s.core.docs!);
      final key = noteLink(doc.chat, doc.id);
      if (s.activeChat != key) {
        store.dispatch(OpenNote(doc.chat, doc.id));
        await tester.pump();
        await tester.pump();
      }
      final before = store.state.notes[key]!.text;
      final said = switch (store.core) {
        final SharedPeer peer => peer.push(),
        final ReferenceCore core => core.machine.handle({'op': 'snapshot'}),
        _ => fail('Expected a reference or paired core'),
      };
      store.dispatch(
        CoreSnapshot(
          Snapshot.fromJson({
            ...said.toJson(),
            'seq': null,
            'docs': [
              for (final d in said.docs!)
                if (d.chat != doc.chat || d.id != doc.id) d.toJson(),
            ],
          }),
        ),
      );
      expect(store.state.activeChat, key);
      expect(store.state.notes[key]!.unavailable, isTrue);
      expect(store.state.notes[key]!.text, before);
      return 'vanish $key';
    case 28 || 29:
      final chat = s.activeChat;
      if (chat == null ||
          s.notes.containsKey(chat) ||
          s.finding != null ||
          s.dialog != null ||
          s.drawerOpen ||
          s.jump != null) {
        return 'address (blocked)';
      }
      Map<String, Draft> drafts(UiState state) =>
          state.convs.map((id, c) => MapEntry(id, c.composer.draft));
      if (action == 28) {
        final target = pick(chats);
        await click(tester, byId(ident('destination', chat)));
        expect(store.state.dialog, isA<PickerDialog>());
        tester.testTextInput.enterText(target);
        await tester.pump();
        await click(tester, byId(ident('picker', target)));
        expect(store.state.dialog, isNull);
        expect(store.state.activeChat, target);
        expect(
          drafts(store.state),
          drafts(s),
          reason: 'address $chat → $target',
        );
        return 'address $chat → $target';
      }
      // Submit a whole request. A command can change the recipient, send
      // a literal slash, or just change the address without sending.
      final (request, address, post) = pick([
        ('/msg @mira hello', '@mira', ('@mira', 'hello')),
        ('//msg @mira hello', chat, (chat, '/msg @mira hello')),
        ('/me waves', chat, (chat, '* waves')),
        ('/join #dev', '#dev', null),
        for (final invalid in invalidCommands) (invalid, chat, null),
      ]);
      tester.testTextInput.enterText(request);
      await tester.pump();
      expect(store.state.conv(chat).draft, request);
      final typed = store.state.conv(chat).composer.draft;
      if (tc.draw(booleans())) {
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      } else {
        await click(tester, byId(ident('send', chat)));
      }
      await tester.pump();
      final after = store.state;
      expect(after.activeChat, address, reason: request);
      expect(after.pending, isEmpty, reason: request);
      expect(
        [for (final r in after.core.rows) (r.chat, r.text)],
        [for (final r in s.core.rows) (r.chat, r.text), ?post],
        reason: '$request in $chat',
      );
      final invalid = invalidCommands.contains(request);
      expect(after.dialog, isNull);
      expect(after.conv(chat).commandError, invalid ? isNotEmpty : isNull);
      expect(drafts(after), {
        ...drafts(s),
        chat: invalid ? typed : Conv.empty.draft,
      }, reason: '$request in $chat');
      return '$request in $chat';
    default:
      if (tc.draw(booleans())) {
        final size = pick(sizes);
        tester.view.physicalSize = size;
        return 'resize $size';
      }
      final state = pick(const [
        AppLifecycleState.inactive, AppLifecycleState.resumed, //
      ]);
      tester.binding.handleAppLifecycleStateChanged(state);
      return 'window ${state.name}';
  }
}

/// Performs one of the keys that arrange the window (N02, N03), so that
/// stacks and spaces build up, and returns its description.
Future<String> arrange(WidgetTester tester, TestCase tc) async {
  final (key, shift) = tc.draw(
    sampled(const [
      // Open beside, then stack it, most often.
      (LogicalKeyboardKey.digit2, true), (LogicalKeyboardKey.digit3, true), //
      (LogicalKeyboardKey.digit7, true), (LogicalKeyboardKey.digit9, true),
      (LogicalKeyboardKey.bracketLeft, false),
      (LogicalKeyboardKey.bracketLeft, false),
      (LogicalKeyboardKey.bracketLeft, false),
      (LogicalKeyboardKey.bracketRight, false),
      (LogicalKeyboardKey.arrowUp, false),
      (LogicalKeyboardKey.arrowDown, false),
      (LogicalKeyboardKey.arrowDown, true),
      (LogicalKeyboardKey.pageDown, true), (LogicalKeyboardKey.pageUp, true),
      (LogicalKeyboardKey.pageDown, false), (LogicalKeyboardKey.pageUp, false),
    ]),
  );
  await chord(tester, key, alt: true, shift: shift);
  return 'Alt+${shift ? 'Shift+' : ''}${key.keyLabel}';
}

void main() {
  for (final (screen, progress) in const [
    (SharedScreen.eventEditor, 'Saving change…'),
    (SharedScreen.listingReview, 'Saving on this device…'),
    (SharedScreen.shareReview, 'Saving the shared copy…'),
  ]) {
    testWidgets('${screen.name} sends once, then shows the saved result', (
      tester,
    ) async {
      const chat = '#dev';
      final peer = SharedPeer(acceptWrites: true, size: SharedSize.large);
      final store = await pumpApp(
        tester,
        core: peer,
        size: const Size(320, 640),
      );
      await alt(tester, LogicalKeyboardKey.digit3);
      tester.testTextInput.enterText('unsent');
      await tester.pump();
      final title = 'é' * 256; // 512 UTF-8 bytes, all in the test fonts.
      await screen.visit(
        tester,
        chat,
        peer: peer,
        title: title,
        allDay: true,
        check: (why) => checkInteraction(tester, store, why),
      );
      final confirm = switch (screen) {
        SharedScreen.eventEditor => find.text('Save'),
        SharedScreen.listingReview => byId('catalog-confirm'),
        _ => byId('library-confirm'),
      };
      final seq = store.state.nextSeq;
      peer.hold = true;
      await click(tester, confirm);
      await tester.pumpAndSettle();
      expect(store.state.nextSeq, seq + 1);
      expect(confirm, findsNothing);
      expect(find.text(progress), findsOneWidget);
      expect(
        find
            .descendant(of: byId('dialog'), matching: find.byTooltip('Close'))
            .hitTestable(),
        findsOneWidget,
      );
      checkInteraction(tester, store, progress);
      await pressKey(tester, LogicalKeyboardKey.tab);
      await tester.pumpAndSettle();
      expect(FocusScope.of(tester.element(byId('dialog'))).hasFocus, isTrue);
      expect(store.state.nextSeq, seq + 1);
      peer.release();
      await tester.pumpAndSettle();
      final state = store.state;
      checkSharedSettled(state, screen.name);
      switch (screen) {
        case SharedScreen.eventEditor:
          expect(find.text('Event saved here.'), findsOneWidget);
          await scrollToEvent(tester, find.text(title));
          expect(find.textContaining('· All day'), findsOneWidget);
          final row = state.core.calendar!.singleWhere((r) => r.mine);
          expect(row.details?.allDay, isTrue);
          expect(row.details?.title, title);
          expect(row.revision, 2);
        case SharedScreen.listingReview:
          expect(find.text('Listing saved on this device.'), findsOneWidget);
          expect(state.catalogDrafts, isEmpty);
          expect(
            state.core.catalog!.rows.singleWhere((r) => r.mine).metadata.title,
            title,
          );
        case SharedScreen.shareReview:
          expect(state.dialog, isNull);
          expect(state.core.filePending?.seq, seq);
          expect(state.core.filePending?.filename, SharedPeer.longName);
          expect(state.core.filePending?.chat, chat);
        default:
          fail('Unexpected review $screen');
      }
      if (screen != SharedScreen.shareReview) {
        expect(find.text(title), findsOneWidget);
        await tester.sendKeyEvent(LogicalKeyboardKey.escape);
        await tester.pumpAndSettle();
      }
      expect(store.state.dialog, isNull);
      expect(store.state.conv(chat).draft, 'unsent');
      expect(typingGoesTo(tester, chat), isTrue);
      tester.testTextInput.enterText('unsent!');
      await tester.pump();
      expect(store.state.conv(chat).draft, 'unsent!');
    });
  }

  for (final screen in const [
    SharedScreen.eventEditor,
    SharedScreen.listingEditor,
    SharedScreen.shareReview,
  ]) {
    testWidgets('${screen.name} loses access without losing the chat draft', (
      tester,
    ) async {
      const chat = '#dev';
      final peer = SharedPeer(acceptWrites: true);
      final store = await pumpApp(tester, core: peer);
      await alt(tester, LogicalKeyboardKey.digit3);
      tester.testTextInput.enterText('unsent');
      await tester.pump();
      await screen.visit(
        tester,
        chat,
        peer: peer,
        check: (why) => checkInteraction(tester, store, why),
      );
      if (screen == SharedScreen.listingEditor) {
        await pressKey(tester, LogicalKeyboardKey.tab);
        await tester.pumpAndSettle();
        expect(focusedId(), 'catalog-edition');
        tester.testTextInput.enterText('Second edition');
        await tester.pump();
        expect(
          store.state.catalogDrafts[chat]?.metadata.edition,
          'Second edition',
        );
      }
      final seq = store.state.nextSeq;
      peer.announce(switch (screen) {
        SharedScreen.eventEditor => {
          'calendar': null,
          'calendar_error': 'storage',
        },
        SharedScreen.listingEditor => {'catalog': null},
        _ => {'file_peer': 'ef' * 32},
      });
      await tester.pumpAndSettle();
      checkInteraction(tester, store, 'lost access to ${screen.name}');
      // Closing the private browser requires its own command.
      expect(
        store.state.nextSeq,
        seq + (screen == SharedScreen.shareReview ? 1 : 0),
      );
      switch (screen) {
        case SharedScreen.eventEditor:
          expect(find.textContaining('Calendar unavailable'), findsOneWidget);
          expect(find.text('Save'), findsNothing);
          expect(find.text('Meetup planning'), findsOneWidget);
          peer.announce({});
          await tester.pumpAndSettle();
          expect(find.text('Meetup planning'), findsOneWidget);
          expect(find.text('Save'), findsOneWidget);
        case SharedScreen.listingEditor:
          expect(store.state.dialog, isA<FilesDialog>());
          expect(byId('catalog:$chat'), findsNothing);
          expect(
            store.state.catalogDrafts[chat]?.metadata.title,
            'Meetup planning',
          );
          peer.announce({});
          await tester.pumpAndSettle();
          await click(tester, byId('catalog:$chat'));
          await tester.pumpAndSettle();
          expect(byId('catalog-resume'), findsOneWidget);
          expect(find.textContaining('Second edition'), findsOneWidget);
        case SharedScreen.shareReview:
          expect(find.text('Folder closed'), findsOneWidget);
          expect(find.textContaining('paired device changed'), findsOneWidget);
          expect(find.textContaining(SharedPeer.filename), findsNothing);
          expect(byId('library-confirm'), findsNothing);
          expect(store.state.core.filePending, isNull);
        default:
          fail('Unexpected screen $screen');
      }
      checkSharedSettled(store.state, screen.name);
      expect(store.state.conv(chat).draft, 'unsent');
    });
  }

  for (final (screen, exit) in const [
    (SharedScreen.eventEditor, 'Close'),
    (SharedScreen.reply, 'Escape'),
    (SharedScreen.listingReview, 'Escape'),
    (SharedScreen.shareReview, 'outside'),
  ]) {
    testWidgets('${screen.name} returns to typing after $exit', (tester) async {
      final peer = SharedPeer(
        size: screen == SharedScreen.eventEditor
            ? SharedSize.empty
            : SharedSize.ordinary,
      );
      final store = await pumpApp(
        tester,
        core: peer,
        size: const Size(320, 640),
      );
      await alt(tester, LogicalKeyboardKey.digit3);
      await tester.enterText(composer('#dev'), 'unsent');
      await tester.pump();
      await visit(tester, store, peer, screen, exit);
    });
  }

  testWidgets('switching spaces behind the drawer keeps both drafts', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(700, 600));
    final first = store.state.activeChat!;
    await tester.enterText(composer(first), 'first draft');
    await alt(tester, LogicalKeyboardKey.digit2, shift: true);
    await alt(tester, LogicalKeyboardKey.digit2);
    await alt(tester, LogicalKeyboardKey.pageDown, shift: true);
    final second = store.state.activeChat!;
    expect(second, isNot(first));
    await tester.enterText(composer(second), 'second draft');
    await tester.tap(find.byTooltip('Conversations'));
    await tester.pump();
    await alt(tester, LogicalKeyboardKey.pageUp);
    expect(store.state.activeChat, first);
    expect(store.state.drawerOpen, isTrue);
    checkInteraction(tester, store, 'switched behind the drawer');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(store.state.drawerOpen, isFalse);
    checkInteraction(tester, store, 'drawer dismissed');
    expect(store.state.conv(first).draft, 'first draft');
    expect(store.state.conv(second).draft, 'second draft');
    expect(store.state.pending, isEmpty);
    tester.testTextInput.enterText('continued');
    await tester.pump();
    expect(store.state.conv(first).draft, 'continued');
    expect(store.state.conv(second).draft, 'second draft');
  });

  testWidgets('the screen always shows the model', (tester) async {
    final handle = tester.ensureSemantics();
    var run = 0;
    await checkProperty((tc) async {
      tester.binding.handleAppLifecycleStateChanged(AppLifecycleState.resumed);
      final peer = tc.draw(booleans(p: 0.4))
          ? SharedPeer(
              size: tc.draw(sampled(SharedSize.values)),
              acceptWrites: tc.draw(booleans()),
            )
          : null;
      final store = await pumpApp(
        tester,
        core: peer,
        key: run++,
        size: tc.draw(sampled(sizes)),
        disposeAtEnd: false,
      );
      final log = <String>[];
      // Remember the core's grants while each editor exists, including
      // when one action both opens a note and removes its listing.
      final grants = <String>{};
      void recordGrants() {
        final state = store.state;
        grants.removeWhere((key) => !state.notes.containsKey(key));
        for (final doc in state.core.docs ?? const <Doc>[]) {
          final key = noteLink(doc.chat, doc.id);
          if (doc.editable && state.notes.containsKey(key)) grants.add(key);
        }
      }

      store.addListener(recordGrants);
      try {
        if (peer != null) {
          await alt(tester, LogicalKeyboardKey.digit3);
          expect(store.state.activeChat, '#dev');
        }
        // Often the window has been arranged before anything else
        // happens.
        final arranged = tc.draw(integers(min: 0, max: 10));
        final n = tc.draw(integers(min: 0, max: 25));
        for (var i = 0; i < arranged + n; i++) {
          final first = store.state.activeSpace.first;
          log.add(
            i < arranged
                ? await arrange(tester, tc)
                : await act(tester, tc, store, grants),
          );
          // Twice: the first frame may itself report a size or focus.
          await tester.pump();
          if (store.state.activeSpace.first != first) {
            await tester.pump(const Duration(milliseconds: 200));
          } else {
            await tester.pump();
          }
          final why = log.join('\n');
          checkInteraction(tester, store, why);
          // The active item keeps the keyboard even across an omission.
          final chat = store.state.activeChat;
          if (chat != null &&
              store.state.dialog == null &&
              !store.state.drawerOpen) {
            final note = store.state.notes[chat];
            if (note != null && note.unavailable && store.state.jump == null) {
              expect(
                store.state.canCompose(chat),
                grants.contains(chat),
                reason: why,
              );
              expect(
                byId(ident('note-leave', note.chat, note.id)),
                findsOneWidget,
                reason: why,
              );
            }
            if (store.state.finding != null) {
              expect(
                typingGoesTo(tester, chat),
                isFalse,
                reason: 'search\n$why',
              );
              expect(
                store.state.canSubmit(chat),
                isFalse,
                reason: 'search\n$why',
              );
            } else if (store.state.notes.containsKey(chat) &&
                composer(chat).evaluate().isEmpty) {
              // The narrow preview replaces the field and holds focus.
              final note = store.state.notes[chat]!;
              expect(
                byId(ident('note-preview', note.chat, note.id)),
                findsOneWidget,
              );
              expect(typingIn(tester), [chat], reason: 'keys\n$why');
            } else {
              expect(typingGoesTo(tester, chat), isTrue, reason: 'keys\n$why');
            }
          }
          // Nor anywhere but the code, on the account screen whose
          // state is for typing one.
          final code = find.descendant(
            of: byId('account-code'),
            matching: find.byType(TextField),
          );
          if (code.evaluate().isNotEmpty &&
              AccountView(store.account).primary == AccountAction.code) {
            expect(
              tester.widget<TextField>(code).focusNode?.hasPrimaryFocus,
              isTrue,
              reason: 'code\n$why',
            );
          }
          checkRoom(tester, store, why);
        }
      } finally {
        await tester.pumpWidget(const SizedBox());
        store.dispose();
      }
    }, testCases: 150);
    handle.dispose();
  });
}
