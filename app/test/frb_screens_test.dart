// The real screens on the real node. Real time, because the node's answers
// come from outside and a test clock would not let them in.
import 'dart:io';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/foundation.dart'
    show debugDefaultTargetPlatformOverride, debugPrintSynchronously;
import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart' show FocusManager;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/desktop_files.dart' show desktopPaths;
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/message_file.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/path.dart' show selectionProblem;
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/fonts.dart';
import 'support/profiles.dart';
import 'support/until.dart';

final _general = generalChannel.id;

Row? _post(UiState s, String text) =>
    s.rowsOf(_general).where((r) => r.text == text).firstOrNull;

/// Writes down each time that the app makes itself a client for the web.
class _Asked extends HttpOverrides {
  var times = 0;

  @override
  HttpClient createHttpClient(SecurityContext? context) {
    times++;
    return super.createHttpClient(context);
  }
}

class _Files extends FileSelectorPlatform {
  late String chosen;

  @override
  Future<List<XFile>> openFiles({
    List<XTypeGroup>? acceptedTypeGroups,
    String? initialDirectory,
    String? confirmButtonText,
  }) async => [XFile(chosen)];
}

void main() {
  // Every frame is drawn, as in a real window. Otherwise only `pump` draws
  // one, and what the app does while it draws would wait for ever.
  LiveTestWidgetsFlutterBinding.ensureInitialized().framePolicy =
      LiveTestWidgetsFlutterBindingFramePolicy.fullyLive;

  testWidgets('two people write, react, edit and come back after a restart', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await loadFontsForPictures();
    final root = await Directory.systemTemp.createTemp('lalia-screens-');
    addTearDown(() => root.delete(recursive: true));
    final alice = await traceWait(
      foundCore('${root.path}/alice', memberName: 'Alice'),
    );
    final bob = await traceWait(
      joinCore(alice, '${root.path}/bob', memberName: 'Bob'),
    );
    final other = Store(bob, clientId: 'bob');

    String? previous;
    void trace(String key, FrbCore core, Store store) {
      final a = core.adapterState;
      final s = store.state;
      final line =
          '$key session=${core.opened.sessionId} rev=${a.rev} phase=${a.phase} '
          'show=${a.lastDeliveredShowNumber}/${a.showNumber} '
          'store=${s.core.rev} coreStopped=${s.coreStopped} '
          'activeChat=${s.activeChat} chats=${s.chats.length} '
          'initialNetworkChat=${store.initialNetworkChat} '
          'saved=${s.channelPrefs.lastChat} '
          'busy=${store.channelPreferencesBusy} error=${store.channelError} '
          'focus=${FocusManager.instance.primaryFocus?.runtimeType}';
      if (line != previous) debugPrintSynchronously(line);
      previous = line;
    }

    Future<Store> window(FrbCore core, String key) async {
      final store = await pumpApp(
        tester,
        core: core,
        key: key,
        disposeAtEnd: false,
      );
      await until(store, (s) {
        trace(key, core, store);
        return s.activeChat == _general;
      });
      await tester.pumpAndSettle();
      return store;
    }

    Future<void> type(String text) async {
      await tester.enterText(composer(_general), text);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    }

    // What is typed here reaches the other person and shows as delivered.
    var mine = await window(alice, 'first');
    await type('hello from the window');
    await until(other, (s) => _post(s, 'hello from the window') != null);
    await until(
      mine,
      (s) => _post(s, 'hello from the window')?.status == 'sent',
    );
    await tester.pumpAndSettle();
    expect(find.text('hello from the window'), findsOneWidget);
    // Nothing stands beside a message that has arrived.
    expect(find.bySemanticsIdentifier(RegExp('^delivery:')), findsNothing);

    // An answer shows under the name of its author.
    bob.send(Command.submit(chat: _general, id: 'b1', text: 'hello back'), 900);
    await until(mine, (s) => _post(s, 'hello back') != null);
    await tester.pumpAndSettle();
    final back = _post(mine.state, 'hello back')!;
    final line = ident('msg', _general, back.id);
    expect(textIn(line, 'hello back'), findsOneWidget);
    expect(textIn(line, '<Bob>'), findsOneWidget);

    await picture(tester, 'message');

    // A reaction from the menu arrives, and the chip takes it back.
    await tester.tap(byId(ident('actions', _general, back.id)));
    await tester.pumpAndSettle();
    await tester.tap(find.bySemanticsLabel('React 👍'));
    await until(
      other,
      (s) => _post(s, 'hello back')!.reactions.containsKey('👍'),
    );
    await until(
      mine,
      (s) => _post(s, 'hello back')!.reactions['👍']?.pending == false,
    );
    await tester.pumpAndSettle();
    await picture(tester, 'reaction');
    await tester.tap(byId(ident('reaction', _general, back.id, '👍')));
    await until(other, (s) => _post(s, 'hello back')!.reactions.isEmpty);
    await until(mine, (s) => _post(s, 'hello back')!.reactions.isEmpty);

    // The author changes a message, and takes another one back.
    Future<void> menu(String text, String choice) async {
      final post = _post(mine.state, text)!;
      await tester.tap(byId(ident('actions', _general, post.id)));
      await tester.pumpAndSettle();
      await tester.tap(find.text(choice));
      await tester.pumpAndSettle();
    }

    await tester.tap(byId(ident('actions', _general, back.id)));
    await tester.pumpAndSettle();
    expect(find.text('Edit message'), findsNothing);
    await tester.tapAt(const Offset(640, 600));
    await tester.pumpAndSettle();
    await menu('hello from the window', 'Edit message');
    expect(find.text('Editing a message'), findsOneWidget);
    await tester.enterText(composer(_general), 'hello again');
    await picture(tester, 'edit');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await until(other, (s) => _post(s, 'hello again')?.edited ?? false);
    await until(mine, (s) => s.conv(_general).editing == null);
    await tester.pumpAndSettle();
    expect(find.text('(edited)'), findsOneWidget);
    expect(find.textContaining('hello from the window'), findsNothing);
    await type('a mistake');
    await until(other, (s) => _post(s, 'a mistake') != null);
    await tester.pumpAndSettle();
    await menu('a mistake', 'Delete message');
    await tester.tap(find.text('Delete'));
    await until(other, (s) => _post(s, 'a mistake') == null);
    await until(mine, (s) => s.dialog == null);
    await tester.pumpAndSettle();
    expect(find.text('Message deleted'), findsOneWidget);
    await picture(tester, 'edited');

    // A private chat has the same actions.
    final bobId = bob.opened.memberIdHex;
    final known = {for (final c in mine.state.core.chats) c.id};
    bool isNew(Chat c) => !known.contains(c.id);
    // Asked for twice, it is the same chat.
    Future<void> privately(String row) async {
      await tester.tap(byId('new-message'));
      await tester.pumpAndSettle();
      await tester.tap(byId(ident('picker', row)));
    }

    await privately('@$bobId');
    await until(mine, (s) => isNew(s.chat(s.activeChat!)!));
    final dm = mine.state.activeChat!;
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('chat', _general)));
    await until(mine, (s) => s.activeChat == _general);
    await tester.pumpAndSettle();
    await privately(dm);
    await until(mine, (s) => s.activeChat == dm);
    expect(mine.state.core.chats.where(isNew), hasLength(1));
    await until(other, (s) => s.listed(dm));
    other.dispatch(SelectChat(dm));
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('chat', _general)));
    await until(mine, (s) => s.activeChat == _general);
    bob.send(Command.submit(chat: dm, id: 'd1', text: 'just us'), 902);
    await until(mine, (s) => s.badgeCount(dm) == 1);
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('chat', dm)));
    await until(mine, (s) => s.rowsOf(dm).any((r) => r.text == 'just us'));
    await tester.pumpAndSettle();
    final post = mine.state.rowsOf(dm).single;
    await tester.tap(byId(ident('actions', dm, post.id)));
    await tester.pumpAndSettle();
    await tester.tap(find.bySemanticsLabel('React 👍'));
    await until(
      mine,
      (s) => s.rowsOf(dm).single.reactions['👍']?.pending == false,
    );
    await until(
      other,
      (s) => s.rowsOf(dm).any((r) => r.reactions.containsKey('👍')),
    );
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('actions', dm, post.id)));
    await tester.pumpAndSettle();
    await tester.tap(find.textContaining('Reply in'));
    await tester.pumpAndSettle();
    await tester.enterText(composer(dm), 'nobody else');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await until(
      other,
      (s) => s
          .rowsOf(dm)
          .any(
            (r) =>
                r.text == 'nobody else' &&
                s.replyTarget(dm, r.replyEvent)?.text == 'just us',
          ),
    );
    await tester.pumpAndSettle();
    expect(find.textContaining('just us'), findsNWidgets(2));
    await picture(tester, 'private');
    await tester.tap(byId(ident('chat', _general)));
    await until(mine, (s) => s.activeChat == _general);

    // Alice makes a channel. Bob gets it, can write there, and has no button
    // to make one himself.
    await tester.tap(byId('new-channel'));
    await until(mine, (s) => s.dialog is NewChannelDialog);
    await tester.pumpAndSettle();
    tester.testTextInput.enterText('tea');
    await tester.pump();
    await picture(tester, 'new-channel');
    await tester.tap(find.text('Create'));
    await until(mine, (s) => s.dialog == null && s.activeChat != _general);
    final tea = mine.state.activeChat!;
    expect(mine.state.chat(tea)!.name, 'tea');
    await until(other, (s) => s.canSendText(tea));
    expect(other.state.canCreateChannel, isFalse);
    expect(other.state.canChangeChannel(tea), isFalse);
    other.dispatch(SelectChat(tea));
    await tester.pumpAndSettle();
    await tester.enterText(composer(tea), 'first in tea');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await until(
      other,
      (s) => s.rowsOf(tea).any((r) => r.text == 'first in tea'),
    );
    bob.send(Command.submit(chat: tea, id: 't1', text: 'milk, please'), 911);
    await until(
      mine,
      (s) => s.rowsOf(tea).any((r) => r.text == 'milk, please'),
    );
    await tester.pumpAndSettle();
    await picture(tester, 'channel');

    Future<void> channelMenu(String choice) async {
      await tester.tap(byId(ident('chat', tea)), buttons: kSecondaryButton);
      await tester.pumpAndSettle();
      await tester.tap(find.text(choice));
      await until(mine, (s) => s.dialog is ChannelDialog || s.title != null);
      await tester.pumpAndSettle();
    }

    await channelMenu('Rename channel');
    tester.testTextInput.enterText('tea room');
    await tester.pump();
    await tester.testTextInput.receiveAction(TextInputAction.done);
    await until(mine, (s) => s.title == null);
    await until(other, (s) => s.chat(tea)?.name == 'tea room');
    await tester.pumpAndSettle();
    await tester.enterText(composer(tea), 'half written');
    await channelMenu('Archive channel');
    await tester.tap(find.text('Archive'));
    await until(other, (s) => s.archived(tea));
    await until(mine, (s) => s.dialog == null && !s.canSendText(tea));
    if (!mine.state.moreExpanded) mine.dispatch(const ToggleMore());
    await tester.pumpAndSettle();
    // What is written stays, and the box says why it cannot go.
    const kept = 'This channel is archived. Your text stays here.';
    expect(find.text(kept), findsOneWidget);
    expect(find.text('half written'), findsOneWidget);
    await picture(tester, 'archived');
    await channelMenu('Restore channel');
    await tester.tap(find.text('Restore'));
    await until(other, (s) => s.canSendText(tea));
    await until(mine, (s) => s.dialog == null && s.canSendText(tea));
    await tester.pumpAndSettle();
    expect(find.text(kept), findsNothing);
    await tester.enterText(composer(tea), '');
    await tester.tap(byId(ident('chat', _general)));
    await until(mine, (s) => s.activeChat == _general);

    // Close the window as the app does, then start again.
    trace('closing tea=$tea general=$_general', alice, mine);
    await traceWait(closeWindow(alice, () async {}));
    mine.dispose();
    mine = await window(
      await traceWait(
        FrbCore.openLocal(dataDir: '${root.path}/alice', localOnly: true),
      ),
      'second',
    );
    await until(mine, (s) => _post(s, 'hello back') != null);
    await tester.pumpAndSettle();
    expect(find.textContaining('hello again'), findsOneWidget);
    expect(find.text('hello back'), findsOneWidget);
    expect(find.text('Message deleted'), findsOneWidget);
    expect(mine.state.chat(tea)?.name, 'tea room');
    mine.dispatch(SelectChat(tea));
    await until(
      mine,
      (s) => s.rowsOf(tea).any((r) => r.text == 'milk, please'),
    );
    mine.dispatch(SelectChat(_general));
    await tester.pumpAndSettle();
    await tester.tap(byId(ident('chat', dm)));
    await until(mine, (s) => s.rowsOf(dm).any((r) => r.text == 'just us'));
    await tester.tap(byId(ident('chat', _general)));
    await until(mine, (s) => s.activeChat == _general);
    await tester.pumpAndSettle();
    await type('still here');
    await until(mine, (s) => _post(s, 'still here') != null);
    await tester.pumpAndSettle();
    expect(find.text('still here'), findsOneWidget);

    await traceWait(mine.core.close());
    mine.dispose();
    await traceWait(other.core.close());
    other.dispose();
  });

  testWidgets('the paperclip is there from the start, and its files arrive', (
    tester,
  ) async {
    await tester.binding.setSurfaceSize(const Size(1280, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    final root = await Directory.systemTemp.createTemp('lalia-paperclip-');
    addTearDown(() => root.delete(recursive: true));
    final alice = await traceWait(
      foundCore('${root.path}/alice', memberName: 'Alice'),
    );
    final bob = await traceWait(
      joinCore(alice, '${root.path}/bob', memberName: 'Bob'),
    );
    final other = Store(bob, clientId: 'bob');
    final messenger = tester.binding.defaultBinaryMessenger;
    final before = FileSelectorPlatform.instance;
    final files = _Files();
    if (Platform.isWindows) {
      FileSelectorPlatform.instance = files;
    } else {
      messenger.setMockMethodCallHandler(
        desktopPaths,
        (call) async => call.method == 'openFiles' ? [files.chosen] : null,
      );
    }
    final paperclip = byId(ident('attach', _general));
    // The real temporary path must pass the chooser's platform checks.
    debugDefaultTargetPlatformOverride = Platform.isWindows
        ? TargetPlatform.windows
        : TargetPlatform.linux;
    try {
      var core = alice;
      for (final start in ['first', 'second', 'third']) {
        final mine = await pumpApp(
          tester,
          core: core,
          key: start,
          disposeAtEnd: false,
        );
        await until(mine, (s) => s.activeChat == _general);
        await tester.pumpAndSettle();
        expect(paperclip, findsOneWidget, reason: '$start start');
        final name = '$start list.txt';
        files.chosen = '${root.path}${Platform.pathSeparator}$name';
        expect(selectionProblem([files.chosen]), isNull);
        await File(files.chosen).writeAsString(start);
        await clickButton(tester, ident('attach', _general));
        await until(mine, (s) => s.waitingFiles(_general).isNotEmpty);
        await tester.pumpAndSettle();
        final waiting = find.byType(MessageFile);
        expect(
          find.descendant(of: waiting, matching: find.text(name)),
          findsOneWidget,
        );
        await tester.enterText(composer(_general), 'from the $start start');
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        if (start == 'first') {
          await until(
            other,
            (s) => _post(s, 'from the $start start')?.files.single.name == name,
          );
        }
        await until(mine, (s) => _post(s, 'from the $start start') != null);
        await tester.pumpAndSettle();
        expect(mine.state.waitingFiles(_general), isEmpty);
        await traceWait(closeWindow(core, () async {}));
        mine.dispose();
        if (start != 'third') {
          core = await traceWait(
            FrbCore.openLocal(dataDir: '${root.path}/alice', localOnly: true),
          );
        }
      }
    } finally {
      debugDefaultTargetPlatformOverride = null;
      if (Platform.isWindows) {
        FileSelectorPlatform.instance = before;
      } else {
        messenger.setMockMethodCallHandler(desktopPaths, null);
      }
    }
    await traceWait(other.core.close());
    other.dispose();
  });

  testWidgets(
    'an own message with a link asks nobody and complains of nothing',
    (tester) async {
      final before = HttpOverrides.current;
      final asked = HttpOverrides.global = _Asked();
      addTearDown(() => HttpOverrides.global = before);
      final root = await Directory.systemTemp.createTemp('lalia-link-');
      addTearDown(() => root.delete(recursive: true));
      final alice = await traceWait(
        foundCore('${root.path}/alice', memberName: 'Alice'),
      );
      final bob = await traceWait(
        joinCore(alice, '${root.path}/bob', memberName: 'Bob'),
      );
      final other = Store(bob, clientId: 'bob');
      final mine = await pumpApp(tester, core: alice, disposeAtEnd: false);
      await until(mine, (s) => s.activeChat == _general);
      await tester.pumpAndSettle();
      // The setting for pictures from outside is on, as in a new profile.
      expect(mine.externalMedia, isTrue);
      for (final text in [
        'see https://link.invalid/page',
        'and a second one',
      ]) {
        await tester.enterText(composer(_general), text);
        await tester.sendKeyEvent(LogicalKeyboardKey.enter);
        await until(other, (s) => _post(s, text) != null);
        await until(mine, (s) => _post(s, text)?.status == 'sent');
        await tester.pumpAndSettle();
        expect(mine.state.lastError, isNull, reason: text);
      }
      expect(
        find.textContaining('link.invalid/page', findRichText: true),
        findsOneWidget,
      );
      expect(asked.times, 0);
      await traceWait(closeWindow(alice, () async {}));
      mine.dispose();
      await traceWait(other.core.close());
      other.dispose();
    },
  );
}
