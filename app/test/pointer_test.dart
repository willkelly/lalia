// What a click or a touch does, and where it must do nothing.

import 'dart:ui' show PointerDeviceKind, SemanticsHitTestBehavior;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show Command, Snapshot;
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/pane.dart' show StackDivider, reactionChoices;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';

const FileKey sample = (chat: '#dev', sender: 'mira', id: 'case');

/// A tap on what is named [id], wherever in the window it is.
Future<void> press(WidgetTester tester, String id) async {
  await tester.ensureVisible(byId(id));
  await tester.pump();
  await tester.tap(byId(id));
  await tester.pumpAndSettle();
}

List<String> open(UiState s) => [for (final item in s.items) item.chat];

class _Stalled extends ReferenceCore {
  @override
  void send(Command command, int seq) {
    if (command.op != 'submit') super.send(command, seq);
  }
}

/// The reference core, which from [pair] on says that it is no
/// simulator, as a paired peer does.
class _Pairing extends ReferenceCore {
  bool paired = false;

  @override
  Stream<Snapshot> get snapshots => super.snapshots.map(
    (s) => paired ? Snapshot.fromJson(s.toJson()..['simulated'] = false) : s,
  );
}

/// The app on a core that can stop being a simulator.
Future<(Store, _Pairing)> pumpPairing(WidgetTester tester) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = const Size(1280, 1000);
  addTearDown(tester.view.reset);
  final core = _Pairing();
  final store = Store(core, clientId: 't');
  addTearDown(store.dispose);
  await tester.pumpWidget(LaliaApp(store: store));
  await tester.pump();
  store.dispatch(const SelectChat('#dev'));
  await tester.pumpAndSettle();
  return (store, core);
}

void main() {
  testWidgets('unanswered replies remain separate when the core stops', (
    tester,
  ) async {
    final core = _Stalled();
    final store = Store(core, clientId: 't');
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    const chat = '#general';
    say(store, chat, 'first', 'Any questions?');
    say(store, chat, 'second', 'When?');
    await tester.pump();
    store.dispatch(const Reply(chat, 'first'));
    await tester.enterText(composer(chat), 'Who?');
    store.dispatch(const Submit(chat));
    store.dispatch(const Reply(chat, 'second'));
    await tester.enterText(composer(chat), 'Tomorrow');
    await core.close();
    await tester.pump();
    expect(store.state.conv(chat).draft, 'Tomorrow');
    expect(
      exposedIds(tester),
      containsAll([
        'drafts:#general',
        'next-draft:#general',
        'copy-draft:#general',
      ]),
    );
    await tester.tap(byId('next-draft:#general'));
    await tester.pump();
    expect(store.state.conv(chat).draft, 'Who?');
    expect(store.state.conv(chat).quote, 'first');
    await tester.tap(find.text('Next draft'));
    await tester.pump();
    expect(store.state.conv(chat).draft, 'Tomorrow');
    expect(store.state.conv(chat).quote, 'second');
  });

  testWidgets(
    'copy a rejected post with indentation and trailing newline intact',
    (tester) async {
      final store = await pumpApp(tester);
      Object? copied;
      tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
        SystemChannels.platform,
        (call) async {
          if (call.method == 'Clipboard.setData') copied = call.arguments;
          return null;
        },
      );
      const text = '    line one\n    line two\n';
      store.dispatch(const Inject(Command('online', {'value': true})));
      await tester.enterText(composer('#general'), text);
      store.dispatch(const Submit('#general'));
      final row = store.state.rowsOf('#general').single;
      expect(row.text, text);
      store.dispatch(
        Inject(
          Command.reject(
            chat: row.chat,
            id: row.id,
            attempt: row.attempt,
            reason: 'refused',
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(byId('actions:#general:${row.id}'));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Copy text'));
      await tester.pumpAndSettle();
      expect(copied, {'text': text});
      expect(store.state.rowsOf('#general').single.status, 'rejected');
    },
  );

  // In a browser with the semantics tree on, a click on a button that
  // tree does not let take focus moved the page's focus out of the
  // composer, Flutter's stayed in it, and the next typing was lost.
  testWidgets('whatever the semantics tree offers to press can take focus', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final emoji = reactionChoices.first;
    say(store, '#general', 'm1', 'hello');
    store.dispatch(ToggleReaction('#general', 'm1', emoji));
    await tester.pumpAndSettle();
    // Conversations, More channels, a reaction and the pane around them.
    expect(byId('chat:#general'), findsOneWidget);
    expect(byId('more'), findsOneWidget);
    expect(byId('reaction:#general:m1:$emoji'), findsOneWidget);
    expect(pressedWithoutFocus(tester), isEmpty);
    expect(
      tester.getSemantics(byId('chat:#general')),
      isSemantics(
        label: '#general',
        isButton: true,
        isSelected: true,
        isFocusable: true,
        hasTapAction: true,
        hasFocusAction: true,
      ),
    );

    // The reactions in a message's menu.
    await tester.tap(byId('actions:#general:m1'));
    await tester.pumpAndSettle();
    expect(
      tester.getSemantics(find.bySemanticsLabel('React $emoji')),
      isSemantics(
        label: 'React $emoji',
        isButton: true,
        isFocusable: true,
        hasTapAction: true,
        hasFocusAction: true,
      ),
    );
  });

  // The person can always type: a click that opens nothing and enters
  // no other input leaves the keyboard in the active composer.
  testWidgets('after a click on any control that opens nothing, typing '
      'goes on in the active composer', (tester) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester, size: const Size(1280, 1000));
    final emoji = reactionChoices.first;
    say(store, '#general', 'm1', 'hello');
    store.dispatch(ToggleReaction('#general', 'm1', emoji));
    await tester.pumpAndSettle();
    var n = 0;
    Future<void> check(String what, Finder target) async {
      expect(target, findsOneWidget, reason: what);
      await click(tester, target);
      await tester.pumpAndSettle();
      final chat = store.state.activeChat!;
      expect(typingGoesTo(tester, chat), isTrue, reason: what);
      tester.testTextInput.enterText('typed ${n += 1}');
      await tester.pump();
      expect(store.state.conv(chat).draft, 'typed $n', reason: what);
    }

    Finder button(String tooltip) =>
        find.byWidgetPredicate((w) => w is IconButton && w.tooltip == tooltip);
    await check('the open conversation\'s row', byId('chat:#general'));
    await check('a reaction', byId('reaction:#general:m1:$emoji'));
    await check('More channels', byId('more'));
    await check('the Simulate bar', byId('sim:two'));
    await check('Send', byId('send:#general'));
    await check('a message', byId('msg:#general:m1'));
    // A menu takes the keyboard while it is open, and gives it back.
    await click(tester, byId('actions:#general:m1'));
    await tester.pumpAndSettle();
    await check(
      'a choice in a menu',
      find.bySemanticsLabel('React ${reactionChoices[1]}'),
    );
    await click(tester, byId('actions:#general:m1'));
    await tester.pumpAndSettle();
    await tester.tapAt(const Offset(5, 5));
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, '#general'), isTrue, reason: 'menu dismissed');
    // Escape closes a menu the click opened, and typing goes on.
    await click(tester, byId('actions:#general:m1'));
    await tester.pumpAndSettle();
    await tester.sendKeyDownEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await tester.sendKeyUpEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(find.bySemanticsLabel('React $emoji'), findsNothing);
    expect(typingGoesTo(tester, '#general'), isTrue, reason: 'menu escaped');
    // A stack: #general over #dev, the keyboard in #general.
    await openBeside(tester, '#dev');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await alt(tester, LogicalKeyboardKey.arrowUp);
    expect(store.state.activeChat, '#general');
    await check('a divider', find.byType(StackDivider));
    await check('another item', find.text('Start the conversation'));
    expect(store.state.activeChat, '#dev');
    await check('Close of another item', button('Close #general'));
    handle.dispose();
  });

  testWidgets('a mouse click on what is no control leaves the keyboard in '
      'the composer', (tester) async {
    debugDefaultTargetPlatformOverride = TargetPlatform.linux;
    final store = await pumpApp(tester);
    await openBeside(tester, '#dev');
    await alt(tester, LogicalKeyboardKey.bracketLeft);
    await alt(tester, LogicalKeyboardKey.arrowUp);
    final chat = store.state.activeChat!;
    expect(typingGoesTo(tester, chat), isTrue);
    for (final spot in [find.byType(StackDivider), find.text('Lalia')]) {
      await tester.tap(spot, kind: PointerDeviceKind.mouse);
      await tester.pump();
      await tester.pump();
      expect(store.state.activeChat, chat);
      expect(typingGoesTo(tester, chat), isTrue, reason: '$spot');
    }
    // The slider a browser makes of the divider lets the pointer through.
    expect(
      tester.getSemantics(find.byType(StackDivider)).hitTestBehavior,
      SemanticsHitTestBehavior.transparent,
    );
    debugDefaultTargetPlatformOverride = null;
  });

  testWidgets('a key that presses a button leaves the keyboard on it', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    final tabbed = FocusManager.instance.primaryFocus;
    expect(typingGoesTo(tester, '#general'), isFalse);
    // What a browser reports when its own Tab moves the page's focus.
    final more = tester.getSemantics(byId('more'));
    await tester.sendKeyDownEvent(LogicalKeyboardKey.tab);
    more.owner!.performAction(more.id, SemanticsAction.focus);
    await tester.pump();
    await tester.sendKeyUpEvent(LogicalKeyboardKey.tab);
    final onMore = FocusManager.instance.primaryFocus;
    expect(onMore, isNot(same(tabbed)));
    expect(typingGoesTo(tester, '#general'), isFalse);
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    await tester.pump();
    expect(store.state.moreExpanded, isTrue);
    expect(FocusManager.instance.primaryFocus, same(onMore));
    handle.dispose();
  });

  // The same of what a shared file and the account add to the window:
  // every state that draws something to press is gone through, so that
  // the rule is not held only of a window that shows none of it.
  testWidgets('a file\'s card, the files list, their dialogs and the '
      'account screen offer nothing to press that cannot take focus', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpPairing(tester);
    final seen = <String>{};
    void check(
      String what,
      List<String> there, {
      List<String> shown = const [],
    }) {
      final ids = exposedIds(tester);
      expect(ids, containsAll([...there, ...shown]), reason: what);
      seen.addAll(ids);
      expect(
        pressedWithoutFocus(tester).where((id) => id != 'Close'),
        isEmpty,
        reason: what,
      );
      for (final id in there) {
        expect(
          focusActions(tester, id),
          isNot(0),
          reason: '$what: nothing under $id to press',
        );
      }
      // Nor does a button that is off take a click from the composer.
      expect(
        clickedWithoutFocus(
          tester,
        ).where((id) => id != 'Close' && id != 'Dismiss menu'),
        isEmpty,
        reason: what,
      );
    }

    // The Simulate bar begins with most of what it has switched off.
    for (final id in const ['sim:file-step', 'sim:file-kept', 'sim:timeout']) {
      expect(
        tester
            .widget<TextButton>(
              find.descendant(of: byId(id), matching: find.byType(TextButton)),
            )
            .onPressed,
        isNull,
        reason: id,
      );
    }
    check('nothing shared yet', ['sim:file', 'sim:file-share']);

    String action(String op, [String sender = 'mira', String id = 'case']) =>
        'file-action:$op:#dev:$sender:$id';
    await press(tester, 'sim:file');
    check('a file offered', [action('download'), 'files:#dev', 'sim:file']);
    await press(tester, action('download'));
    check(
      'a file on its way',
      [
        action('cancel'),
        'sim:file-step',
        'sim:file-finish',
        'sim:file-lost',
        'sim:file-back',
      ],
      shown: ['file-progress:#dev:mira:case'],
    );
    await press(tester, 'sim:file-finish');
    check('a file on this device', [
      action('open'),
      action('export'),
      action('verify'),
    ]);
    await press(tester, 'sim:file-share');
    check('a file of one\'s own', [
      action('approve', 'will', 'notes'),
      action('revoke', 'will', 'notes'),
    ]);
    await press(tester, action('approve', 'will', 'notes'));
    check('a copy being kept', [
      'sim:file-kept-step',
      'sim:file-kept',
      'sim:file-refused',
    ]);

    // What a dialog covers is in no tree; what it shows is held to the
    // same.  The barrier is the one thing only a pointer presses.
    await press(tester, 'files:#dev');
    check('the files shared', [
      'file-view:#dev:mira:case',
      'file-view:#dev:will:notes',
    ]);
    await press(tester, 'file-view:#dev:mira:case');
    expect(store.state.dialog, isNull);
    await press(tester, action('verify'));
    expect(store.state.dialog, isA<FileDemoDialog>());
    check('nothing to check', [], shown: ['dialog']);
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();
    check('the way to the account', ['account']);
    await press(tester, 'account');
    check('not registered', ['account-begin', 'account-check']);
    await press(tester, 'account-begin');
    check(
      'a code asked for',
      shown: ['account-code', 'account-submit'],
      ['account-begin', 'account-check', 'sim:account-confirm'],
    );
    await tester.enterText(
      find.descendant(
        of: byId('account-code'),
        matching: find.byType(TextField),
      ),
      '76543210',
    );
    await tester.pumpAndSettle();
    check('a code typed', ['account-submit', 'sim:account-error']);
    await press(tester, 'sim:account-error');
    expect(find.text('Offline'), findsOneWidget);
    // The barrier behind a menu, as behind a dialog, only closes it.
    expect(
      pressedWithoutFocus(tester).where((id) => id != 'Dismiss menu'),
      isEmpty,
      reason: 'the failures',
    );
    await tester.tap(find.text('Offline'));
    await tester.pumpAndSettle();
    await press(tester, 'account-check');
    check('a failure said', ['account-dismiss'], shown: ['account-error']);
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();

    // A paired peer saves a copy where the person says.
    core.paired = true;
    store.dispatch(const Inject(Command.snapshot()));
    await tester.pumpAndSettle();
    expect(byId('sim:file'), findsNothing);
    await press(tester, action('export'));
    await tester.enterText(
      find.descendant(
        of: byId('file-export-path'),
        matching: find.byType(TextField),
      ),
      '/copy',
    );
    await tester.pumpAndSettle();
    check(
      'where to save a copy',
      ['file-export-save'],
      shown: ['file-export-path'],
    );
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();
    // And is asked for the path of a file of this device to share.
    check('a composer with a file to attach', ['attach:#dev']);
    await press(tester, 'attach:#dev');
    check(
      'which file to share, not said yet',
      [],
      shown: ['file-offer-path', 'file-offer-problem', 'file-offer-save'],
    );
    await tester.enterText(
      find.descendant(
        of: byId('file-offer-path'),
        matching: find.byType(TextField),
      ),
      '/file',
    );
    await tester.pumpAndSettle();
    check(
      'which file to share',
      ['file-offer-save'],
      shown: ['file-offer-path', 'file-offer-shown'],
    );
    // Every control a card has had was there to be held to this.
    expect(
      {
        for (final id in seen)
          if (id.startsWith('file-action:')) id.split(':')[1],
      },
      {
        'download',
        'cancel',
        'open',
        'export',
        'verify',
        'approve',
        'revoke',
        'expire',
      },
    );
    handle.dispose();
  });

  testWidgets('after a click on a file\'s card or on what plays its peer, '
      'typing goes on in the composer', (tester) async {
    final handle = tester.ensureSemantics();
    final (store, core) = await pumpPairing(tester);
    var n = 0;
    void types(String what) {
      expect(store.state.dialog, isNull, reason: what);
      expect(typingGoesTo(tester, '#dev'), isTrue, reason: what);
      tester.testTextInput.enterText('typed ${n += 1}');
      expect(store.state.conv('#dev').draft, 'typed $n', reason: what);
    }

    Future<void> check(String id) async {
      await clickButton(tester, id);
      types(id);
    }

    String action(String op, [String sender = 'mira', String id = 'case']) =>
        'file-action:$op:#dev:$sender:$id';
    await check('sim:file');
    await check(action('download'));
    expect(store.state.file(sample)?.download, 'fetching');
    await check('sim:file-step');
    await check('sim:file-lost');
    await check('sim:file-back');
    await check(action('cancel'));
    await check(action('download'));
    await check('sim:file-finish');
    expect(store.state.file(sample)?.download, 'cached');
    await check('sim:file-share');
    await check(action('approve', 'will', 'notes'));
    await check('sim:file-kept-step');
    await check('sim:file-refused');
    await check(action('approve', 'will', 'notes'));
    await check('sim:file-kept');
    await check(action('revoke', 'will', 'notes'));

    // What opens a dialog gives the keyboard to it, and its closing
    // gives it back, by the pointer or by Escape.
    for (final op in const ['open', 'verify']) {
      await clickButton(tester, action(op));
      expect(store.state.dialog, isA<FileDemoDialog>(), reason: op);
      expect(typingGoesTo(tester, '#dev'), isFalse, reason: op);
      await click(tester, find.byTooltip('Close'));
      await tester.pumpAndSettle();
      types('$op closed');
    }
    await clickButton(tester, 'files:#dev');
    expect(store.state.dialog, isA<FilesDialog>());
    await clickButton(tester, 'file-view:#dev:mira:case');
    await tester.pumpAndSettle();
    types('a file viewed in its chat');

    // The place of a copy is typed in the dialog that asks for it, as
    // a paired peer has one to save.
    core.paired = true;
    store.dispatch(const Inject(Command.snapshot()));
    await tester.pumpAndSettle();
    await clickButton(tester, action('export'));
    await tester.pumpAndSettle();
    expect(typingGoesTo(tester, '#dev'), isFalse);
    final path = find.descendant(
      of: byId('file-export-path'),
      matching: find.byType(TextField),
    );
    expect(
      tester
          .widget<EditableText>(
            find.descendant(of: path, matching: find.byType(EditableText)),
          )
          .focusNode
          .hasPrimaryFocus,
      isTrue,
    );
    tester.testTextInput.enterText('/copy');
    await tester.pump();
    expect(
      store.state.dialog,
      isA<FileExportDialog>().having((d) => d.path, 'path', '/copy'),
    );
    expect(store.state.conv('#dev').draft, 'typed $n');
    await clickButton(tester, 'file-export-save');
    await tester.pumpAndSettle();
    types('a copy asked for');
    handle.dispose();
  });

  testWidgets('on the account screen a click leaves the keyboard in the '
      'code while one is asked for, and closing gives it to the composer', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    final code = find.descendant(
      of: byId('account-code'),
      matching: find.byType(TextField),
    );
    var n = 100;
    void types(String what) {
      expect(
        tester.widget<TextField>(code).focusNode!.hasPrimaryFocus,
        isTrue,
        reason: what,
      );
      tester.testTextInput.enterText('${n += 1}');
      expect(store.account.code, '$n', reason: what);
      expect(store.state.conv('#general').draft, '', reason: what);
    }

    await clickButton(tester, 'account');
    expect(store.state.dialog, isA<AccountDialog>());
    expect(typingGoesTo(tester, '#general'), isFalse);
    await clickButton(tester, 'account-begin');
    await tester.pumpAndSettle();
    types('registration begun');
    await clickButton(tester, 'account-check');
    await tester.pumpAndSettle();
    types('checked again');
    await clickButton(tester, 'sim:account-confirm');
    await tester.pumpAndSettle();
    types('confirmed in the browser');
    // The menu of failures has the keyboard while it is open.
    await clickButton(tester, 'sim:account-error');
    await tester.pumpAndSettle();
    await click(tester, find.text('Offline'));
    await tester.pumpAndSettle();
    types('a failure chosen');
    await clickButton(tester, 'account-check');
    await tester.pumpAndSettle();
    // A failure has its way out, and the screen puts the keyboard on
    // that: it is not taken from there.
    expect(byId('account-error'), findsOneWidget);
    expect(
      FocusManager.instance.primaryFocus?.debugLabel,
      'account-check',
      reason: 'a failure said',
    );
    await clickButton(tester, 'account-dismiss');
    await tester.pumpAndSettle();
    types('the failure dismissed');

    // A key that moves the keyboard to a button leaves it there.
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.pump(Duration.zero);
    await tester.pump();
    expect(tester.widget<TextField>(code).focusNode!.hasPrimaryFocus, isFalse);
    expect(store.state.dialog, isA<AccountDialog>());

    await click(tester, find.byTooltip('Close'));
    await tester.pumpAndSettle();
    expect(store.state.dialog, isNull);
    expect(typingGoesTo(tester, '#general'), isTrue);
    tester.testTextInput.enterText('hello');
    expect(store.state.conv('#general').draft, 'hello');
    handle.dispose();
  });

  testWidgets('Tab pressed straight after a click on a button moves the '
      'keyboard on from it, and the composer does not take it back', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    final more = tester.getSemantics(byId('more'));
    more.owner!.performAction(more.id, SemanticsAction.focus);
    await tester.pump();
    await tester.tap(byId('more'));
    // The frame after the click; what gives the keyboard back is queued.
    await tester.pump();
    expect(store.state.moreExpanded, isTrue);
    final clicked = FocusManager.instance.primaryFocus;
    expect(typingGoesTo(tester, '#general'), isFalse);
    await tester.sendKeyDownEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    final tabbed = FocusManager.instance.primaryFocus;
    expect(tabbed, isNot(same(clicked)));
    await tester.pump(Duration.zero);
    await tester.sendKeyUpEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    expect(FocusManager.instance.primaryFocus, same(tabbed));
    expect(typingGoesTo(tester, '#general'), isFalse);
    handle.dispose();
  });

  testWidgets('the Send button sends what is typed, and only then', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    final button = find.descendant(
      of: byId('send:#general'),
      matching: find.byType(IconButton),
    );
    // Nothing typed, or only spaces: the button is off and does nothing.
    for (final blank in ['', '   ']) {
      await tester.enterText(composer('#general'), blank);
      await tester.pump();
      expect(
        tester.widget<IconButton>(button).onPressed,
        isNull,
        reason: 'draft "$blank"',
      );
      await tester.tap(button);
      await tester.pump();
      expect(store.state.rowsOf('#general'), isEmpty);
      expect(store.state.pending, isEmpty);
    }

    await tester.enterText(composer('#general'), 'hello there');
    await tester.pump();
    expect(tester.widget<IconButton>(button).onPressed, isNotNull);
    await tester.tap(button);
    await tester.pump();
    expect(store.state.rowsOf('#general').single.text, 'hello there');
    // Once: in the log, and no longer in the composer.
    expect(find.text('hello there'), findsOneWidget);
    expect(
      tester.widget<TextField>(composer('#general')).controller!.text,
      isEmpty,
    );
    expect(tester.widget<IconButton>(button).onPressed, isNull);
  });

  testWidgets('a click beside a dialog closes it and reaches nothing under', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    final before = open(store.state);
    expect(before, ['#general', '#dev']);
    final row = tester.getCenter(byId('chat:#music'));
    final close = tester.getCenter(find.byTooltip('Close #dev'));

    for (final dialog in ['Overview', 'Quick switcher']) {
      for (final under in [row, close]) {
        await tester.tap(find.byTooltip(dialog));
        await tester.pump();
        expect(byId('dialog'), findsOneWidget, reason: dialog);
        await tester.tapAt(under);
        await tester.pump();
        final why = '$dialog, clicked at $under';
        expect(byId('dialog'), findsNothing, reason: why);
        expect(store.state.dialog, isNull, reason: why);
        expect(open(store.state), before, reason: why);
        expect(store.state.activeChat, '#general', reason: why);
      }
    }
    // The same two places do act once nothing covers them.
    await tester.tapAt(close);
    await tester.pump();
    expect(open(store.state), ['#general']);
    await tester.tapAt(row);
    await tester.pump();
    expect(open(store.state), ['#music']);
  });

  testWidgets('a touch beside the drawer closes it and reaches nothing under', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(700, 600));
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    await tester.pump();
    final before = open(store.state);
    expect(before, ['#general', '#dev']);
    final close = tester.getCenter(find.byTooltip('Close #general'));
    final overview = tester.getCenter(find.byTooltip('Overview'));

    for (final under in [close, overview]) {
      await tester.tap(find.byTooltip('Conversations'));
      await tester.pump();
      expect(store.state.drawerOpen, isTrue);
      expect(byId('sidebar'), findsOneWidget);
      await tester.tapAt(under);
      await tester.pump();
      final why = 'touched at $under';
      expect(store.state.drawerOpen, isFalse, reason: why);
      expect(byId('sidebar'), findsNothing, reason: why);
      expect(open(store.state), before, reason: why);
      expect(store.state.dialog, isNull, reason: why);
      expect(byId('dialog'), findsNothing, reason: why);
    }
  });

  testWidgets('clicking a picker row opens that conversation', (tester) async {
    final store = await pumpApp(tester);
    await tester.tap(find.byTooltip('Quick switcher'));
    await tester.pump();
    await tester.enterText(
      find.descendant(
        of: byId('picker-query'),
        matching: find.byType(TextField),
      ),
      'oo',
    );
    await tester.pump();
    expect(
      [for (final c in store.state.pickerMatches) c.id],
      ['#woodworking', '#books', '#cooking'],
    );
    await tester.tap(byId('picker:#cooking'));
    await tester.pump();
    expect(store.state.activeChat, '#cooking');
    expect(byId('dialog'), findsNothing);
    expect(byId('pane:#cooking'), findsOneWidget);
    expect(byId('pane:#woodworking'), findsNothing);
  });

  testWidgets('clicking an Overview card makes that pane the active one', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    await tester.pump();
    expect(store.state.activeChat, '#general');

    await tester.tap(find.byTooltip('Overview'));
    await tester.pump();
    await tester.tap(byId('overview:#dev'));
    await tester.pump();
    await tester.pump();
    expect(store.state.activeChat, '#dev');
    expect(byId('dialog'), findsNothing);
    expect(open(store.state), ['#general', '#dev']);
    expect(
      tester.widget<TextField>(composer('#dev')).focusNode!.hasFocus,
      isTrue,
    );

    // The card of the pane already in use just closes the dialog.
    await tester.tap(find.byTooltip('Overview'));
    await tester.pump();
    await tester.tap(byId('overview:#dev'));
    await tester.pump();
    expect(store.state.activeChat, '#dev');
    expect(byId('dialog'), findsNothing);
  });

  testWidgets('a new messages pill reads its own pane and only that one', (
    tester,
  ) async {
    final store = await pumpApp(tester, size: const Size(1280, 500));
    store.dispatch(const SelectChat('#dev', beside: true));
    for (var i = 0; i < 40; i++) {
      say(store, '#general', 'g$i', 'gen $i');
      say(store, '#dev', 'd$i', 'dev $i');
    }
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#general');
    // Both panes are scrolled back, each with something new below.
    await tester.drag(find.text('gen 39'), const Offset(0, 300));
    await tester.drag(find.text('dev 39'), const Offset(0, 300));
    await tester.pumpAndSettle();
    say(store, '#general', 'g40', 'gen 40');
    say(store, '#dev', 'd40', 'dev 40');
    say(store, '#dev', 'd41', 'dev 41');
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#general');
    expect(textIn('latest:#general', '1 new message'), findsOneWidget);
    expect(textIn('latest:#dev', '42 new messages'), findsOneWidget);
    expect(find.text('dev 41').hitTestable(), findsNothing);

    // The pill of the pane not in use, with no other click into it:
    // whoever taps it is reading that pane.
    await tester.tap(byId('latest:#dev'));
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.conv('#dev').atEnd, isTrue);
    expect(store.state.conv('#dev').unread, 0);
    expect(find.text('dev 41').hitTestable(), findsOneWidget);
    expect(byId('latest:#dev'), findsNothing);
    expect(
      tester.widget<TextField>(composer('#dev')).focusNode!.hasFocus,
      isTrue,
    );
    // The other pane stays where its reader left it, unread.
    expect(open(store.state), ['#general', '#dev']);
    expect(store.state.conv('#general').atEnd, isFalse);
    expect(store.state.conv('#general').unread, 1);
    expect(textIn('latest:#general', '1 new message'), findsOneWidget);
    expect(find.text('gen 40').hitTestable(), findsNothing);
  });

  testWidgets('Cancel reply drops the quote in its own pane', (tester) async {
    final store = await pumpApp(tester);
    store.dispatch(const SelectChat('#dev', beside: true));
    say(store, '#dev', 'm1', 'who is in?');
    await tester.pump();
    await tester.tap(byId('actions:#dev:m1'));
    await tester.pumpAndSettle();
    await tester.tap(find.text('Reply in #dev'));
    await tester.pumpAndSettle();
    expect(find.text('Replying to mira: who is in?'), findsOneWidget);

    // Only the addressed draft can be cancelled.
    await tester.tap(pane('#general'));
    await tester.pump();
    expect(store.state.activeChat, '#general');
    expect(find.byTooltip('Cancel reply'), findsNothing);
    await tester.tap(pane('#dev'));
    await tester.pumpAndSettle();
    expect(find.text('Replying to mira: who is in?'), findsOneWidget);
    await tester.tap(find.byTooltip('Cancel reply'));
    await tester.pump();
    expect(byId('quote:#dev'), findsNothing);
    expect(find.textContaining('Replying to'), findsNothing);
    expect(find.byTooltip('Cancel reply'), findsNothing);

    await tester.tap(composer('#dev'));
    await tester.pump();
    await tester.enterText(composer('#dev'), 'me');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    final sent = store.state.rowsOf('#dev').last;
    expect(sent.text, 'me');
    expect(sent.reply, isNull);
    expect(byId('excerpt:#dev:${sent.id}'), findsNothing);
    expect(find.textContaining('↳'), findsNothing);
  });
}
