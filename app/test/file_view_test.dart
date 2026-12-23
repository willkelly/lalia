// W02, "A shared file", walked through the window: the Simulate bar
// plays Mira and the network, the card's own buttons play Will, and the
// reference machine is the core.

import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/reference_core.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/file_card.dart';
import 'package:lalia/ui/file_view.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/path.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';
import 'support/sim.dart';

const mb = 1024 * 1024;
const FileKey sample = (chat: '#dev', sender: 'mira', id: 'case');
const card = 'file:#dev:mira:case';
const FileKey mine = (chat: '#dev', sender: 'will', id: 'notes');
String button(String op) => 'file-action:$op:#dev:mira:case';

Future<void> tap(WidgetTester tester, String id) async {
  await tester.ensureVisible(byId(id));
  await tester.pump();
  await tester.tap(byId(id));
  await tester.pumpAndSettle();
}

/// What the card says under the file's name.
String status(WidgetTester tester, [String of = card]) {
  final texts = tester
      .widgetList<Text>(
        find.descendant(of: byId(of), matching: find.byType(Text)),
      )
      .map((t) => t.data)
      .toList();
  // Name, size, status; then the buttons.
  return texts[2] ?? fail('no status in $texts');
}

/// The controls the card offers, by their `op`.
List<String> offered(WidgetTester tester) => [
  for (final id in exposedIds(tester))
    if (id.startsWith('file-action:')) id.split(':')[1],
];

FileRow theCard(Store store) =>
    store.state.file(sample) ?? fail('no card for the sample');

/// Every `download` and `cancel` the core was asked for, in order.
List<String> asked(List<Command> sent) => [
  for (final c in sent)
    if (c.op == 'file')
      if (c.args['action'] case {'op': final String op}) op,
];

/// A core that writes down what it is sent.
class Recording implements Core {
  Recording(this.core, this.sent);
  final Core core;
  final List<Command> sent;

  @override
  Stream<Snapshot> get snapshots => core.snapshots;

  @override
  void send(Command command, int seq) {
    sent.add(command);
    core.send(command, seq);
  }

  @override
  Future<void> close() => core.close();
}

/// Where [Paired] says the core keeps its only copy of a file.
const cache = '/profile/blobs';

/// The reference core as a paired peer shows itself: no simulator, and
/// every answer names the file in its private store, as the answer to
/// an `open` does.  [refuse] is the code the next `export` fails with.
class Paired implements Core {
  Paired(this.sent);
  final ReferenceCore core = ReferenceCore();
  final List<Command> sent;
  String? refuse;

  @override
  Stream<Snapshot> get snapshots => core.snapshots.map((s) {
    final j = s.toJson()..['simulated'] = false;
    if (j['seq'] != null) j['file_path'] = '$cache/c2ba19d8';
    if (j['seq'] != null && refuse != null) {
      j
        ..['error'] = refuse
        ..['error_kind'] = refuse
        ..['file_error'] = refuse;
      refuse = null;
    }
    return Snapshot.fromJson(j);
  });

  @override
  void send(Command command, int seq) {
    sent.add(command);
    core.send(command, seq);
  }

  @override
  Future<void> close() => core.close();
}

/// The reference core with every file's post lost: no row is one, no
/// card names one, and the core warns of it for a file of one's own,
/// as a peer does whose post could not be made (`doc/files.md`).
class Unposted implements Core {
  Unposted(this.sent);
  final ReferenceCore core = ReferenceCore();
  final List<Command> sent;

  @override
  Stream<Snapshot> get snapshots => core.snapshots.map((s) {
    final j = s.toJson();
    if (j['rows'] case final List<Object?> rows) {
      rows.removeWhere((r) => r is Map && r['file'] != null);
    }
    if (j['files'] case final List<Object?> files) {
      for (final f in files) {
        if (f is Map) {
          f
            ..remove('post_id')
            ..remove('ts');
          if (f['outgoing'] == true) j['file_error'] ??= 'file_post_failed';
        }
      }
    }
    return Snapshot.fromJson(j);
  });

  @override
  void send(Command command, int seq) {
    sent.add(command);
    core.send(command, seq);
  }

  @override
  Future<void> close() => core.close();
}

void main() {
  // An offer whose post is missing is still authorised: the peer can
  // fetch it, and only its card can withdraw it.  A file received
  // without a post is no less there to be fetched.
  testWidgets('a file without a post is listed with all its card offers', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final sent = <Command>[];
    final store = Store(Unposted(sent), clientId: 't');
    addTearDown(store.dispose);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pump();
    store.dispatch(const SelectChat('#dev'));
    store.dispatch(Inject(Command.fileOffer(ts: 1)));
    store.dispatch(
      Inject(
        Command.fileOffer(
          sender: 'will',
          id: 'notes',
          filename: 'notes.zip',
          ts: 2,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(store.state.core.files, hasLength(2));
    expect(store.state.core.rows.where((r) => r.file != null), isEmpty);
    // Neither is in the chat; the header leads to both.
    expect(byId(card), findsNothing);
    expect(byId('file:#dev:will:notes'), findsNothing);
    await tap(tester, 'files:#dev');
    expect(find.text('A shared file has no post in its chat yet.'), findsOne);
    List<String> listed(String sender, String id) => [
      for (final name in exposedIds(tester))
        if (name.startsWith('shared-file-action:') &&
            name.endsWith(':#dev:$sender:$id'))
          name.split(':')[1],
    ];
    String from(String sender, String id) => tester
        .widget<Text>(
          find.descendant(
            of: byId('shared-file-from:#dev:$sender:$id'),
            matching: find.byType(Text),
          ),
        )
        .data!;
    expect(listed('will', 'notes'), ['approve', 'revoke', 'expire']);
    expect(listed('mira', 'case'), ['download']);
    expect(from('will', 'notes'), endsWith('Not yet in #dev'));
    expect(from('mira', 'case'), endsWith('No post in #dev'));
    expect(byId('file-view:#dev:will:notes'), findsNothing);
    expect(byId('file-view:#dev:mira:case'), findsNothing);
    expect(
      pressedWithoutFocus(tester).where((name) => name != 'Close'),
      isEmpty,
    );

    // The file received is fetched from here, and stopped.
    await tap(tester, 'shared-file-action:download:#dev:mira:case');
    expect(theCard(store).download, 'fetching');
    expect(store.state.dialog, isA<FilesDialog>());
    expect(listed('mira', 'case'), ['cancel']);
    expect(byId('shared-file-progress:#dev:mira:case'), findsOneWidget);
    await tap(tester, 'shared-file-action:cancel:#dev:mira:case');
    expect(listed('mira', 'case'), ['download']);
    await tap(tester, 'shared-file-action:download:#dev:mira:case');
    store.dispatch(Inject(Command.fileProgress(bytes: 24 * mb)));
    await tester.pumpAndSettle();
    expect(listed('mira', 'case'), ['open', 'export', 'verify']);
    // What a card opens takes the list's place.
    await tap(tester, 'shared-file-action:verify:#dev:mira:case');
    expect(store.state.dialog, isA<FileDemoDialog>());
    await tester.tap(find.byTooltip('Close'));
    await tester.pumpAndSettle();

    // The file of one's own is withdrawn from here.
    await tap(tester, 'files:#dev');
    await tap(tester, 'shared-file-action:revoke:#dev:will:notes');
    expect(asked(sent), ['download', 'cancel', 'download', 'verify', 'revoke']);
    expect(store.state.file(mine)?.access, 'revoked');
    expect(listed('will', 'notes'), isEmpty);
    expect(find.text('You withdrew this file'), findsOneWidget);
    expect(store.state.dialog, isA<FilesDialog>());
    handle.dispose();
  });

  testWidgets('a copy is saved only at a full path: until then the button '
      'is off and says why, and the path is shown as it will be sent', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final sent = <Command>[];
    final launched = <Uri>[];
    final store = Store(
      Paired(sent),
      clientId: 't',
      launch: (uri) async {
        launched.add(uri);
        return true;
      },
    );
    addTearDown(store.dispose);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pump();
    store.dispatch(const SelectChat('#dev'));
    store.dispatch(Inject(Command.fileOffer(ts: 1)));
    await tester.pumpAndSettle();
    await tap(tester, button('download'));
    store.dispatch(Inject(Command.fileProgress(bytes: 24 * mb)));
    await tester.pumpAndSettle();
    await tap(tester, button('open'));
    final field = find.descendant(
      of: byId('file-export-path'),
      matching: find.byType(TextField),
    );
    String said(String id) => tester
        .widget<Text>(
          find.descendant(of: byId(id), matching: find.byType(Text)),
        )
        .data!;
    Future<void> refused(String path, String why) async {
      await tester.enterText(field, path);
      await tester.pump();
      expect(said('file-export-problem'), contains(why), reason: '"$path"');
      expect(byId('file-export-shown'), findsNothing);
      expect(
        tester
            .widget<TextButton>(
              find.descendant(
                of: byId('file-export-save'),
                matching: find.byType(TextButton),
              ),
            )
            .onPressed,
        isNull,
        reason: '"$path"',
      );
      // Neither the button nor Enter sends anything.
      await tester.tap(byId('file-export-save'), warnIfMissed: false);
      await tester.testTextInput.receiveAction(TextInputAction.done);
      await tester.pump();
      expect(asked(sent), ['download'], reason: '"$path"');
      expect(store.state.dialog, isA<FileExportDialog>());
    }

    await refused('', 'Type the full path');
    await refused('   ', 'A full path starts with /');
    await refused('case.zip', 'A full path starts with /');
    await refused('./case.zip', 'A full path starts with /');
    await refused('~/case.zip', '~ is not replaced');
    await refused('/home/will/', 'names a folder');

    // A space at the end is part of the name: it is shown, and sent.
    const path = '/home/will/My Files/día ';
    await tester.enterText(field, path);
    await tester.pump();
    expect(byId('file-export-problem'), findsNothing);
    expect(said('file-export-shown'), 'Will be saved and opened as “$path”');
    await tap(tester, 'file-export-save');
    expect(asked(sent), ['download', 'export']);
    expect(sent.last.args['action'], containsPair('path', path));
    expect(launched, [Uri.parse('file:///home/will/My%20Files/d%C3%ADa%20')]);
    expect(launched.single.toFilePath(windows: false), path);
    handle.dispose();
  });

  // The file the core keeps is its only copy, and the path it answers
  // an `open` with is writable: a program that saved over it would
  // spoil it.  Another program is only ever given a copy the person
  // had saved somewhere of their choosing.
  testWidgets('no program is handed the file the core keeps: opening saves '
      'a copy and opens that', (tester) async {
    final sent = <Command>[];
    final launched = <Uri>[];
    final core = Paired(sent);
    final store = Store(
      core,
      clientId: 't',
      launch: (uri) async {
        launched.add(uri);
        return true;
      },
    );
    addTearDown(store.dispose);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pump();
    store.dispatch(const SelectChat('#dev'));
    store.dispatch(Inject(Command.fileOffer(ts: 1)));
    await tester.pumpAndSettle();
    await tap(tester, button('download'));
    store.dispatch(Inject(Command.fileProgress(bytes: 24 * mb)));
    await tester.pumpAndSettle();
    expect(theCard(store).controls, ['open', 'export', 'verify']);
    void neverTheCache() {
      expect(
        launched.where((uri) => uri.toFilePath().startsWith(cache)),
        isEmpty,
      );
      // Nor is the core asked for that path, which nothing here plays.
      expect(asked(sent), isNot(contains('open')));
    }

    // Open asks where the copy is to go, and says what it is for.
    await tap(tester, button('open'));
    expect(store.state.dialog, isA<FileExportDialog>());
    expect(asked(sent), ['download']);
    expect(find.textContaining('never handed'), findsOneWidget);
    await tester.enterText(
      find.descendant(
        of: byId('file-export-path'),
        matching: find.byType(TextField),
      ),
      '/home/will/case.zip',
    );
    await tester.pump();
    await tap(tester, 'file-export-save');
    expect(asked(sent), ['download', 'export']);
    expect(launched, [Uri.file('/home/will/case.zip')]);
    neverTheCache();

    // A copy that could not be saved is not opened.
    launched.clear();
    core.refuse = 'destination_exists';
    await tap(tester, button('open'));
    await tester.enterText(
      find.descendant(
        of: byId('file-export-path'),
        matching: find.byType(TextField),
      ),
      '/home/will/case.zip',
    );
    await tester.pump();
    await tap(tester, 'file-export-save');
    expect(asked(sent).last, 'export');
    expect(launched, isEmpty);
    // The dialog stays and says why, over the path as it was typed.
    expect(store.state.dialog, isA<FileExportDialog>());
    expect(
      tester
          .widget<Text>(
            find.descendant(
              of: byId('file-export-refused'),
              matching: find.byType(Text),
            ),
          )
          .data,
      contains('already a file there'),
    );
    expect(
      tester
          .widget<TextField>(
            find.descendant(
              of: byId('file-export-path'),
              matching: find.byType(TextField),
            ),
          )
          .controller!
          .text,
      '/home/will/case.zip',
    );
    // Another place, typed there, is saved to and opened.
    await tester.enterText(
      find.descendant(
        of: byId('file-export-path'),
        matching: find.byType(TextField),
      ),
      '/home/will/case 2.zip',
    );
    await tester.pump();
    await tap(tester, 'file-export-save');
    expect(store.state.dialog, isNull);
    expect(launched, [Uri.parse('file:///home/will/case%202.zip')]);
    launched.clear();

    // Saving a copy alone opens nothing.
    await tap(tester, button('export'));
    await tester.enterText(
      find.descendant(
        of: byId('file-export-path'),
        matching: find.byType(TextField),
      ),
      '/home/will/other.zip',
    );
    await tester.pump();
    await tap(tester, 'file-export-save');
    expect(launched, isEmpty);
    // Checking the copy is answered with the path too, and opens none.
    await tap(tester, button('verify'));
    expect(asked(sent).last, 'verify');
    expect(launched, isEmpty);
    neverTheCache();
  });

  testWidgets('W02: a transfer survives its source going and coming', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1280, 800);
    addTearDown(tester.view.reset);
    final sent = <Command>[];
    final store = Store(
      Recording(ReferenceCore(), sent),
      clientId: 't',
      launch: (uri) async => fail('Unexpected launch: $uri'),
      preview: (url) async => fail('Unexpected preview: $url'),
    );
    addTearDown(store.dispose);
    await tester.pumpWidget(LaliaApp(store: store));
    await tester.pumpAndSettle();

    // Will is writing in #dev when the file comes.
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tester.enterText(composer('#dev'), 'the fix is in');
    await tester.pump();
    expect(byId(card), findsNothing);
    expect(byId('files:#dev'), findsNothing);

    // 1. Mira's file is offered: one card, at its post, not downloaded.
    await tap(tester, 'sim:file');
    expect(byId(card), findsOneWidget);
    expect(status(tester), 'Not downloaded');
    expect(
      find.descendant(of: byId(card), matching: find.text('case.zip')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: byId(card), matching: find.text('24 MB')),
      findsOneWidget,
    );
    expect(offered(tester), ['download']);
    expect(byId('file-progress:#dev:mira:case'), findsNothing);
    // The post is the card, not a second line saying the name.
    expect(find.text('case.zip'), findsOneWidget);
    final post = store.state.filePost(theCard(store))!;
    expect(post.author, 'mira');

    // 2. Download; 8 MB arrive.
    await tap(tester, button('download'));
    expect(status(tester), 'Downloading · 0 of 24 MB');
    expect(offered(tester), ['cancel']);
    await tap(tester, 'sim:file-step');
    expect(status(tester), 'Downloading · 8 of 24 MB');
    final bar = tester.getSemantics(byId('file-progress:#dev:mira:case'));
    expect(bar.value, '33%');

    // 3. The source is lost: what came stays, and it waits.
    await tap(tester, 'sim:file-lost');
    expect(status(tester), 'Waiting for a source · 8 of 24 MB');
    expect(offered(tester), ['cancel']);
    expect(theCard(store).bytes, 8 * mb);
    // Nothing moves while there is no source.
    expect(
      tester
          .widget<TextButton>(
            find.descendant(
              of: byId('sim:file-step'),
              matching: find.byType(TextButton),
            ),
          )
          .onPressed,
      isNull,
    );

    // 4. Cancel, once, at 8 MB: back to the offer, nothing kept.
    await tap(tester, button('cancel'));
    expect(status(tester), 'Not downloaded · mira is not reachable');
    expect(theCard(store).bytes, 0);
    expect(offered(tester), ['download']);
    expect(byId('file-progress:#dev:mira:case'), findsNothing);

    // 5. Start again, reach 8 MB again, and lose the source again.
    await tap(tester, button('download'));
    expect(status(tester), 'Waiting for a source · 0 of 24 MB');
    await tap(tester, 'sim:file-back');
    expect(status(tester), 'Downloading · 0 of 24 MB');
    await tap(tester, 'sim:file-step');
    await tap(tester, 'sim:file-lost');
    expect(status(tester), 'Waiting for a source · 8 of 24 MB');

    // Meanwhile Will looks elsewhere and comes back: the card is as it
    // was, and so is what he was writing.
    await tester.tap(byId('chat:#general'));
    await tester.pumpAndSettle();
    expect(byId(card), findsNothing);
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    expect(status(tester), 'Waiting for a source · 8 of 24 MB');
    expect(store.state.conv('#dev').draft, 'the fix is in');

    // 6. The peer returns, and this time nothing is cancelled: it goes
    // on from 8 MB by itself.
    final before = asked(sent).length;
    await tap(tester, 'sim:file-back');
    expect(status(tester), 'Downloading · 8 of 24 MB');
    expect(theCard(store).bytes, 8 * mb);
    expect(asked(sent).length, before, reason: 'nothing was asked again');
    await tap(tester, 'sim:file-step');
    expect(status(tester), 'Downloading · 16 of 24 MB');

    // 7. It completes, from the 8 MB it had: the card offers the file.
    await tap(tester, 'sim:file-finish');
    expect(status(tester), 'On this device');
    expect(offered(tester), ['open', 'export', 'verify']);
    expect(byId('file-progress:#dev:mira:case'), findsNothing);
    expect(theCard(store).bytes, 24 * mb);

    // Check: cancelled once, started twice, and nothing else asked.
    expect(asked(sent), ['download', 'cancel', 'download']);
    // One attachment: one card, one post, however often it was offered.
    await tap(tester, 'sim:file');
    expect(byId(card), findsOneWidget);
    expect(store.state.core.files, hasLength(1));
    expect(
      store.state.core.rows.where((r) => r.file != null).map((r) => r.id),
      [post.id],
    );
    expect(store.state.lastError, isNull);
    expect(status(tester), 'On this device');
    // The same #dev draft, untouched by all of it.
    expect(store.state.conv('#dev').draft, 'the fix is in');
    expect(
      tester.widget<TextField>(composer('#dev')).controller?.text,
      'the fix is in',
    );

    // 8. Open file: a demo has no file, and says so instead of nothing.
    await tap(tester, button('open'));
    expect(byId('dialog'), findsOneWidget);
    expect(find.text('Nothing to open'), findsOneWidget);
    expect(find.textContaining('case.zip is a sample'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    expect(byId('dialog'), findsNothing);
    await tap(tester, button('export'));
    expect(find.text('Nothing to save'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
    await tap(tester, button('verify'));
    expect(find.text('Nothing to check'), findsOneWidget);
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();

    // 9. Shared > Files > View in #dev shows the same card; and again.
    for (var round = 0; round < 2; round++) {
      await tester.tap(byId('chat:#general'));
      await tester.pumpAndSettle();
      await tester.tap(byId('chat:#dev'));
      await tester.pumpAndSettle();
      await tap(tester, 'files:#dev');
      expect(byId('shared-file:#dev:mira:case'), findsOneWidget);
      // The card itself, with what the one in the chat offers.
      expect(
        find.descendant(
          of: byId('shared-file:#dev:mira:case'),
          matching: find.text('case.zip'),
        ),
        findsOneWidget,
      );
      expect(byId('shared-file-action:export:#dev:mira:case'), findsOneWidget);
      await tap(tester, 'file-view:#dev:mira:case');
      expect(byId('dialog'), findsNothing, reason: 'round $round');
      expect(store.state.activeChat, '#dev');
      expect(byId(card), findsOneWidget);
      expect(store.state.reveal, isNull, reason: 'the log showed it');
      final where = tester.getRect(byId(card));
      final log = tester.getRect(pane('#dev'));
      expect(log.contains(where.topLeft), isTrue);
      expect(log.contains(where.bottomRight), isTrue);
    }
    expect(store.state.core.files, hasLength(1));
    expect(store.state.conv('#dev').draft, 'the fix is in');
    handle.dispose();
  });

  testWidgets('the card is reached and worked by keyboard alone', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tap(tester, 'sim:file');

    // Everything on the card that can be tapped can be focused.
    SemanticsNode node(String id) => tester.getSemantics(byId(id));
    bool tappable(SemanticsNode n) =>
        n.getSemanticsData().hasAction(SemanticsAction.tap);
    bool focusable(SemanticsNode n) =>
        isSemantics(isFocusable: true).matches(n, {});
    // How many things under [n] can be tapped; each can be focused.
    int check(SemanticsNode n) {
      var found = 0;
      if (tappable(n)) {
        expect(focusable(n), isTrue, reason: '$n');
        found++;
      }
      n.visitChildren((child) {
        found += check(child);
        return true;
      });
      return found;
    }

    expect(check(node(card)), 1);
    expect(check(node(button('download'))), 1);

    // Tab reaches the button from the composer's side; Enter presses it.
    final download = find.descendant(
      of: byId(button('download')),
      matching: find.byType(TextButton),
    );
    bool onButton() {
      final at = FocusManager.instance.primaryFocus?.context;
      return find
          .descendant(
            of: download,
            matching: find.byElementPredicate((e) => e == at),
          )
          .evaluate()
          .isNotEmpty;
    }

    var steps = 0;
    while (!onButton()) {
      expect(steps++, lessThan(200), reason: 'Tab never reached the card');
      await tester.sendKeyEvent(LogicalKeyboardKey.tab);
      await tester.pump();
    }
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(store.state.file(sample)?.download, 'fetching');
    expect(check(node(button('cancel'))), 1);
    handle.dispose();
  });

  testWidgets('the card offers the core\'s controls and no others', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tap(tester, 'sim:file');
    for (final step in [
      button('download'),
      'sim:file-step',
      'sim:file-lost',
      'sim:file-back',
      'sim:file-finish',
    ]) {
      expect(offered(tester), store.state.file(sample)?.controls);
      await tap(tester, step);
    }
    expect(offered(tester), ['open', 'export', 'verify']);
    // Withdrawn after it came: still here, still to be opened.
    store.dispatch(Inject(Command.fileRevoke()));
    await tester.pumpAndSettle();
    expect(status(tester), 'On this device · mira has withdrawn the offer');
    expect(offered(tester), ['open', 'export', 'verify']);
    handle.dispose();
  });

  testWidgets('a withdrawn offer has no buttons; a refusal is said', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tap(tester, 'sim:file');
    await tap(tester, button('download'));
    await tap(tester, 'sim:file-step');
    store.dispatch(Inject(Command.fileRevoke()));
    await tester.pumpAndSettle();
    expect(status(tester), 'mira withdrew this file');
    expect(offered(tester), isEmpty);
    expect(byId('file-progress:#dev:mira:case'), findsNothing);
    expect(store.state.lastError, isNull);

    // A refused file command says why in words, not by its code.
    store.dispatch(Inject(Command.fileProgress(bytes: 1)));
    await tester.pumpAndSettle();
    expect(store.state.core.fileError, isNotNull);
    expect(store.state.lastError, isNot(contains('_')));
    handle.dispose();
  });

  testWidgets('a post whose card the core does not list is a plain message', (
    tester,
  ) async {
    final store = await pumpApp(tester);
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tap(tester, 'sim:file');
    final s = store.state.core;
    final post = s.rows.singleWhere((r) => r.file != null);
    // The same snapshot from a core that has forgotten the card.
    final j = s.toJson()
      ..['rev'] = s.rev + 1
      ..['files'] = <Object?>[];
    store.dispatch(CoreSnapshot(Snapshot.fromJson(j)));
    await tester.pumpAndSettle();
    expect(byId(card), findsNothing);
    final line = byId('msg:#dev:${Uri.encodeComponent(post.id)}');
    expect(line, findsOneWidget);
    expect(
      find.descendant(of: line, matching: find.textContaining('case.zip')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: line, matching: find.text('File unavailable')),
      findsOneWidget,
    );
    expect(find.byType(FileCard), findsNothing);
    expect(byId('files:#dev'), findsNothing);
  });

  testWidgets('P03: a file of one\'s own, kept by the peer and ended', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    const own = 'file:#dev:will:notes';
    String act(String op) => 'file-action:$op:#dev:will:notes';
    bool pressable(String id) =>
        tester
            .widget<TextButton>(
              find.descendant(of: byId(id), matching: find.byType(TextButton)),
            )
            .onPressed !=
        null;
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();

    // Shared: the card is at its post, which is the local member's.
    await tap(tester, 'sim:file-share');
    expect(byId(own), findsOneWidget);
    expect(status(tester, own), 'Shared from this device');
    // The core would open its copy of the file; with no copy to save
    // somewhere and open instead, that is not offered.
    expect(store.state.file(mine)?.controls, [
      'open',
      'approve',
      'revoke',
      'expire',
    ]);
    expect(offered(tester), ['approve', 'revoke', 'expire']);
    expect(status(tester, own), isNot(contains('Update Lalia')));
    final post = store.state.core.rows.singleWhere((r) => r.file != null);
    expect((post.author, post.file?.sender), ('will', 'will'));
    expect(find.text('notes.zip'), findsOneWidget);
    // Nobody saves a copy that was not asked for.
    expect(pressable('sim:file-kept'), isFalse);

    // Asked to keep a copy, Mira saves it; while she is away she
    // reports nothing.
    await tap(tester, act('approve'));
    expect(status(tester, own), 'Saving a copy with mira · 0 of 24 MB');
    expect(offered(tester), ['revoke', 'expire']);
    await tap(tester, 'sim:file-kept-step');
    expect(status(tester, own), 'Saving a copy with mira · 8 of 24 MB');
    expect(
      tester.getSemantics(byId('file-progress:#dev:will:notes')).value,
      '33%',
    );
    await tap(tester, 'sim:file-lost');
    expect(
      status(tester, own),
      'Saving a copy with mira · 8 of 24 MB · mira is not connected',
    );
    expect(pressable('sim:file-kept-step'), isFalse);
    expect(pressable('sim:file-kept'), isFalse);
    await tap(tester, 'sim:file-back');
    await tap(tester, 'sim:file-kept-step');
    // All of it saved is not yet kept.
    expect(status(tester, own), 'Saving a copy with mira · 16 of 24 MB');
    await tap(tester, 'sim:file-kept');
    expect(status(tester, own), 'mira keeps a copy available');
    expect(offered(tester), ['revoke', 'expire']);
    expect(byId('file-progress:#dev:will:notes'), findsNothing);

    // Shared again it is the same card; and Mira's file of another
    // name is another.
    await tap(tester, 'sim:file-share');
    await tap(tester, 'sim:file');
    expect(store.state.core.files, hasLength(2));
    expect(byId(own), findsOneWidget);
    expect(byId(card), findsOneWidget);
    expect(status(tester, own), 'mira keeps a copy available');

    // Ended: nothing more is offered of it.
    await tap(tester, act('expire'));
    expect(status(tester, own), 'You ended sharing of this file');
    expect([
      for (final id in exposedIds(tester))
        if (id.startsWith('file-action:') && id.endsWith(':will:notes')) id,
    ], isEmpty);
    expect(store.state.lastError, isNull);
    handle.dispose();
  });

  testWidgets('a peer that will not keep a copy can be asked again', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    final store = await pumpApp(tester);
    const own = 'file:#dev:will:notes';
    await tester.tap(byId('chat:#dev'));
    await tester.pumpAndSettle();
    await tap(tester, 'sim:file-share');
    await tap(tester, 'file-action:approve:#dev:will:notes');
    await tap(tester, 'sim:file-refused');
    expect(
      status(tester, own),
      'mira\'s device declined to keep this copy, and does not say why. '
      'Ask them, then choose "Keep a copy available" to ask again.',
    );
    expect(offered(tester), ['approve', 'revoke', 'expire']);
    await tap(tester, 'file-action:approve:#dev:will:notes');
    expect(status(tester, own), 'Saving a copy with mira · 0 of 24 MB');
    // Withdrawn while she saves: nothing is kept.
    await tap(tester, 'file-action:revoke:#dev:will:notes');
    expect(status(tester, own), 'You withdrew this file');
    expect(offered(tester), isEmpty);
    expect(store.state.lastError, isNull);
    handle.dispose();
  });

  group('the model', () {
    Sim offeredSim() => Sim()..run(Inject(Command.fileOffer(ts: 5)));

    test('asks only for what the card allows, one thing at a time', () {
      final sim = offeredSim();
      sim.fire(const FileAct(sample, 'open'));
      expect(sim.effects, isEmpty, reason: 'not downloaded: no open');
      sim.fire(const FileAct(sample, 'download'));
      expect(sim.effects, hasLength(1));
      expect(sim.s.fileBusy(sim.s.file(sample)!), isTrue);
      // Until that is answered nothing more is asked of the file.
      sim.fire(const FileAct(sample, 'download'));
      expect(sim.effects, isEmpty);
      sim.deliverAll();
      expect(sim.s.fileBusy(sim.s.file(sample)!), isFalse);
      expect(sim.s.file(sample)!.download, 'fetching');
      sim.fire(const FileAct(sample, 'download'));
      expect(sim.effects, isEmpty, reason: 'fetching: only cancel');
      // A file nobody offered.
      sim.fire(const FileAct((chat: '#dev', sender: 'mira', id: 'x'), 'open'));
      expect(sim.effects, isEmpty);
    });

    test('a warning about files is a notice, not a failed command', () {
      final sim = offeredSim();
      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['seq'] = null
        ..['file_error'] = 'file_post_failed';
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      expect(sim.s.lastError, isNull);
      expect(sim.s.fileNotice, 'A shared file has no post in its chat yet.');
      expect(sim.s.file(sample), isNotNull, reason: 'the card stays');
      // It lasts exactly as long as the core says it.
      j
        ..['rev'] = sim.s.core.rev + 1
        ..remove('file_error');
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      expect(sim.s.fileNotice, isNull);
    });

    test('a card without its post among the rows is not gone to', () {
      final sim = offeredSim();
      final card = sim.s.core.files!.single;
      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['rows'] = <Object?>[];
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      expect(sim.s.file(sample)?.postId, card.postId);
      sim.fire(const ShowFiles('#dev'));
      sim.fire(const RevealFile(sample));
      expect(sim.s.reveal, isNull);
      expect(sim.s.lastError, 'Could not find the post of case.zip.');
      expect(sim.s.dialog, isA<FilesDialog>());
    });

    test('with a paired core, a copy is saved where the person says', () {
      final sim = offeredSim()
        ..run(const FileAct(sample, 'download'))
        ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      sim.fire(const FileAct(sample, 'export'));
      expect(sim.effects, isEmpty, reason: 'asks where first');
      expect(sim.s.dialog, isA<FileExportDialog>());
      sim.fire(const ConfirmExport());
      expect(sim.effects, isEmpty, reason: 'no path, no command');
      sim.fire(const ExportPath('/home/will/case.zip'));
      sim.fire(const ConfirmExport());
      final send = sim.effects.whereType<SendCommand>().single;
      expect(send.command.args['action'], {
        'op': 'export',
        'chat': '#dev',
        'id': 'case',
        'sender': 'mira',
        'path': '/home/will/case.zip',
      });
      // The dialog waits for the answer; the go-ahead was one, and the
      // path is not changed under it.
      final waiting = isA<FileExportDialog>()
          .having((d) => d.path, 'path', '/home/will/case.zip')
          .having((d) => d.sent, 'sent', send.seq);
      expect(sim.s.dialog, waiting);
      sim.fire(const ConfirmExport());
      expect(sim.effects, isEmpty);
      sim.fire(const ExportPath('/elsewhere'));
      expect(sim.s.dialog, waiting);
      final answer = sim.inFlight.removeLast().toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      sim.fire(CoreSnapshot(Snapshot.fromJson(answer)));
      expect(sim.s.dialog, isNull);
      expect(sim.effects, isEmpty, reason: 'saved, not opened');
    });

    // The place of a copy is the person's own: once sent it is kept in
    // the open dialog and nowhere else, and goes with the dialog.
    property('the path of a copy is kept nowhere but in its dialog', (tc) {
      final sim = offeredSim()
        ..run(const FileAct(sample, 'download'))
        ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
      void paired(Map<String, Object?> j) => sim.fire(
        CoreSnapshot(
          Snapshot.fromJson(
            j
              ..['rev'] = sim.s.core.rev + 1
              ..['simulated'] = false,
          ),
        ),
      );
      paired(sim.s.core.toJson());
      const paths = ['/private-a/x', '/private b/y ', '', 'private-c'];
      final typed = <String>{};
      var opened = 0;
      final steps = tc.draw(integers(min: 1, max: 30));
      for (var i = 0; i < steps; i++) {
        final d = sim.s.dialog;
        switch (tc.draw(integers(min: 0, max: 6))) {
          case 0:
            sim.fire(
              FileAct(sample, tc.draw(sampled(const ['open', 'export']))),
            );
          case 1:
            final path = tc.draw(sampled(paths));
            if (d is FileExportDialog && d.sent == null) typed.add(path);
            sim.fire(ExportPath(path));
          case 2:
            final free = !sim.s.fileBusy(sim.s.file(sample)!);
            sim.fire(const ConfirmExport());
            final sends = sim.effects.whereType<SendCommand>();
            if (d is FileExportDialog &&
                d.sent == null &&
                pathProblem(d.path) == null &&
                free) {
              expect(
                sends.single.command.args['action'],
                containsPair('path', d.path),
              );
            } else {
              expect(sends, isEmpty);
            }
          case 3:
            sim.fire(const Escape());
            expect(sim.s.dialog, isNot(isA<FileExportDialog>()));
          case 4:
            // The answer: the copy is saved, or there is one there.
            if (sim.inFlight.isNotEmpty) {
              final j = sim.inFlight.removeAt(0).toJson();
              if (tc.draw(booleans(p: 0.3))) {
                j
                  ..['error'] = 'destination_exists'
                  ..['error_kind'] = 'destination_exists'
                  ..['file_error'] = 'destination_exists';
              }
              paired(j);
              final launched = sim.effects.whereType<OpenFile>();
              // Only a copy whose dialog was still open is opened, from
              // the path that dialog had.
              if (launched.isNotEmpty) {
                expect(d, isA<FileExportDialog>());
                if (d is FileExportDialog) {
                  expect(launched.single.path, d.path);
                  expect(d.open, isTrue);
                  expect(j['error'], isNull);
                }
                opened++;
              }
            }
          case 5:
            if (tc.draw(booleans(p: 0.2))) {
              sim.fire(const CoreStopped('gone'));
              expect(sim.s.dialog, isNot(isA<FileExportDialog>()));
              expect(sim.s.filing, isEmpty);
            }
          default:
            sim.fire(const SelectChat('#general'));
        }
        final state = jsonEncode(sim.s.toJson());
        final now = sim.s.dialog;
        for (final path in typed) {
          if (path.isEmpty) continue;
          expect(
            state.contains(path),
            now is FileExportDialog && now.path == path,
            reason: 'step $i: "$path" in $state',
          );
        }
      }
      expect(opened, lessThanOrEqualTo(steps));
    });

    test('the path an answer names is never opened: a saved copy is', () {
      final sim = offeredSim()
        ..run(const FileAct(sample, 'download'))
        ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
      // A simulator's answer that named a path would open nothing.
      sim.fire(const FileAct(sample, 'open'));
      final demo = sim.inFlight.removeLast().toJson()
        ..['file_path'] = '/cache/blob';
      sim.fire(CoreSnapshot(Snapshot.fromJson(demo)));
      expect(sim.effects.whereType<OpenFile>(), isEmpty);
      sim.fire(const Escape());

      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      sim.fire(const FileAct(sample, 'open'));
      expect(sim.effects, isEmpty, reason: 'asks where the copy goes');
      expect(
        sim.s.dialog,
        isA<FileExportDialog>().having((d) => d.open, 'open', isTrue),
      );
      sim.fire(const ExportPath('/home/will/case.zip'));
      expect(
        sim.s.dialog,
        isA<FileExportDialog>().having((d) => d.open, 'open', isTrue),
      );
      sim.fire(const ConfirmExport());
      final send = sim.effects.whereType<SendCommand>().single;
      expect(send.command.args['action'], containsPair('op', 'export'));
      expect(sim.effects.whereType<OpenFile>(), isEmpty, reason: 'not yet');
      final answer = sim.inFlight.removeLast().toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false
        ..['file_path'] = '/cache/blob';
      expect(answer['seq'], send.seq);
      sim.fire(CoreSnapshot(Snapshot.fromJson(answer)));
      expect(
        sim.effects.whereType<OpenFile>().single.path,
        '/home/will/case.zip',
      );
      expect(sim.s.dialog, isNull);

      // Closed before the copy is saved, the dialog takes the path with
      // it: the copy is saved, and there is nothing to open it from.
      sim.fire(const FileAct(sample, 'open'));
      sim.fire(const ExportPath('/home/will/other.zip'));
      sim.fire(const ConfirmExport());
      sim.fire(const Escape());
      expect(jsonEncode(sim.s.toJson()), isNot(contains('other.zip')));
      final late = sim.inFlight.removeLast().toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      sim.fire(CoreSnapshot(Snapshot.fromJson(late)));
      expect(sim.effects.whereType<OpenFile>(), isEmpty);
      expect(sim.s.lastError, isNull);
    });

    // The core would take any other path from the folder it runs in,
    // and no `file:` address can be made of one.
    test('only a full path is a place on this device, and none is '
        'changed', () {
      for (final bad in const [
        '',
        ' ',
        '   ',
        'case.zip',
        './case.zip',
        '../case.zip',
        '~/case.zip',
        '~',
        ' /home/will/case.zip',
        'C:\\Users\\will\\case.zip',
        '\\\\host\\share\\case.zip',
        'file:///home/will/case.zip',
        '/home/will/',
        '/',
        // A `file:` address is made without `.` and `..` parts, and the
        // core takes them as they are: through a link, the copy saved
        // and the copy opened would be two files.
        '/a/link/../new',
        '/a/./b',
        '/a/..',
        '/..',
        '/.',
        '/a//b',
        '//a',
      ]) {
        expect(pathProblem(bad), isNotNull, reason: '"$bad"');
      }
      expect(pathProblem('~/case.zip'), contains('~ is not replaced'));
      expect(
        Uri.file('/a/link/../new', windows: false).toFilePath(windows: false),
        '/a/new',
        reason: 'what the opener would have been given',
      );
      expect(pathProblem('/a//b'), 'Use a path without // in it.');
      // Half a character, which no address can carry: the one thing
      // found that goes into an address and comes out another.
      expect(pathProblem('/a\ud800b'), 'This path cannot be used as written.');
      for (final dotted in const ['/a/link/../new', '/a/./b', '/a/..', '/..']) {
        expect(
          pathProblem(dotted),
          'Use a path without . or .. parts.',
          reason: dotted,
        );
      }
      for (final good in const [
        '/home/will/case.zip',
        '/home/will/My Files/case study.zip',
        '/home/will/día/ファイル.zip',
        '/home/will/ends in a space ',
        '/home/will/a  b\t#c?d%20e',
        '/~',
        // Dots in a name are not parts of their own, and what looks
        // like an escape is the name's own characters.
        '/a/b..',
        '/a/..b',
        '/a/...',
        '/a/.b',
        '/a/%2e%2e/b',
        '/a/%/b#c?d',
        '/a\\b',
      ]) {
        expect(pathProblem(good), isNull, reason: '"$good"');
        expect(quotedPath(good), '“$good”');
        // The address made of it is one of that very file.
        final uri = Uri.file(good, windows: false);
        expect(uri.scheme, 'file');
        expect(uri.toFilePath(windows: false), good);
      }
    });

    property('a path that is taken is sent as typed, and its address '
        'names that very file', (tc) {
      final typed = tc.draw(text(maxSize: 30));
      final path = tc.draw(booleans(p: 0.9)) ? '/$typed' : typed;
      final uri = Uri.file(
        path.isEmpty ? '/' : path,
        windows: false,
      ).toFilePath(windows: false);
      if (pathProblem(path) != null) return;
      expect(uri, path);
      final sim = offeredSim()
        ..run(const FileAct(sample, 'download'))
        ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      sim.fire(const FileAct(sample, 'open'));
      sim.fire(ExportPath(path));
      sim.fire(const ConfirmExport());
      final send = sim.effects.whereType<SendCommand>().single;
      expect(send.command.args['action'], containsPair('path', path));
      expect(
        jsonDecode(send.command.encode(send.seq)),
        containsPair('action', containsPair('path', path)),
      );
    });

    test('nothing is sent while the place for a copy is not a full path, '
        'and what is typed is sent as it is', () {
      Sim cached() {
        final sim = offeredSim()
          ..run(const FileAct(sample, 'download'))
          ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
        final j = sim.s.core.toJson()
          ..['rev'] = sim.s.core.rev + 1
          ..['simulated'] = false;
        sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
        return sim;
      }

      for (final bad in const ['', '  ', 'x', './x', '~/x', ' /x', '/x/']) {
        final sim = cached()..fire(const FileAct(sample, 'open'));
        sim.fire(ExportPath(bad));
        sim.fire(const ConfirmExport());
        expect(sim.effects, isEmpty, reason: '"$bad"');
        expect(sim.s.dialog, isA<FileExportDialog>(), reason: '"$bad"');
        expect(sim.s.filing, isEmpty);
      }
      for (final good in const [
        '/home/will/My Files/día ',
        '/x  y/ z',
        '/a#b?c%20d',
      ]) {
        final sim = cached()..fire(const FileAct(sample, 'open'));
        sim.fire(ExportPath(good));
        sim.fire(const ConfirmExport());
        final send = sim.effects.whereType<SendCommand>().single;
        expect(send.command.args['action'], containsPair('path', good));
        final answer = sim.inFlight.removeLast().toJson()
          ..['rev'] = sim.s.core.rev + 1
          ..['simulated'] = false;
        sim.fire(CoreSnapshot(Snapshot.fromJson(answer)));
        expect(sim.effects.whereType<OpenFile>().single.path, good);
      }
    });

    // A paired peer names the two sides of a file by their endpoints'
    // ids, where the simulator has `will` and `mira`.
    group('with a paired peer', () {
      final local = 'a1' * 32;
      final remote = 'b2' * 32;

      /// A file of one's own and one received, as a paired peer lists
      /// them; [ids] is whether it says which endpoint is which.
      Sim paired({bool ids = true, bool named = true}) {
        final sim = offeredSim()
          ..run(
            Inject(
              Command.fileOffer(
                sender: 'will',
                id: 'notes',
                filename: 'notes.zip',
                ts: 6,
              ),
            ),
          )
          ..run(const FileAct(mine, 'approve'))
          ..run(
            Inject(Command.fileRecorder('retained', chat: '#dev', id: 'notes')),
          );
        String side(Object? who) => who == 'will' ? local : remote;
        final j = sim.s.core.toJson()
          ..['rev'] = sim.s.core.rev + 1
          ..['simulated'] = false
          ..['file_peer'] = remote;
        if (ids) {
          j
            ..['local_endpoint'] = local
            ..['remote_endpoint'] = remote;
        }
        if (j['chats'] case final List<Object?> chats) {
          chats.removeWhere(
            (c) => c is Map && c['kind'] == 'dm' && c['id'] != '@mira',
          );
          if (!named) chats.removeWhere((c) => c is Map && c['kind'] == 'dm');
        }
        if (j['files'] case final List<Object?> files) {
          for (final f in files) {
            if (f is Map<String, Object?>) {
              for (final key in const ['sender', 'recipient', 'recorder']) {
                f[key] = side(f[key]);
              }
            }
          }
        }
        j['rows'] = <Object?>[];
        sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
        return sim;
      }

      for (final ids in const [true, false]) {
        test('the sender of one\'s own file is oneself, '
            '${ids ? 'by the core\'s id' : 'by the card alone'}', () {
          final s = paired(ids: ids).s;
          final own = s.core.files!.singleWhere((f) => f.outgoing);
          final theirs = s.core.files!.singleWhere((f) => !f.outgoing);
          expect((own.sender, theirs.sender), (local, remote));
          expect(s.fileParty(own, own.sender), 'You');
          expect(s.fileParty(own, own.recipient), 'mira');
          expect(s.fileParty(own, own.recorder), 'mira');
          expect(s.fileParty(theirs, theirs.sender), 'mira');
          expect(s.fileParty(theirs, theirs.recipient), 'You');
          // The card says who keeps the copy, and by no id.
          String says(FileRow f) => fileCard(
            f,
            name: (who) => s.fileParty(f, who, me: 'this device'),
          ).status;
          expect(says(own), 'mira keeps a copy available');
          expect(says(theirs), 'Not downloaded');
        });
      }

      test('a peer without a name stays unnamed', () {
        final s = paired(named: false).s;
        final own = s.core.files!.singleWhere((f) => f.outgoing);
        expect(s.fileParty(own, own.sender), 'You');
        expect(s.fileParty(own, own.recorder), 'Unnamed member');
        expect(fileCard(own).status, 'Unnamed member keeps a copy available');
        // An id that is neither side's is nobody's name.
        expect(s.fileParty(own, 'c3' * 32), 'Unnamed member');
      });

      test('an id that is neither side\'s is not called the peer', () {
        final s = paired().s;
        final own = s.core.files!.singleWhere((f) => f.outgoing);
        expect(s.fileParty(own, 'c3' * 32), 'Unnamed member');
      });
    });

    test('a card that may be opened and not saved offers no opening', () {
      final sim = offeredSim()
        ..run(const FileAct(sample, 'download'))
        ..run(Inject(Command.fileProgress(bytes: 24 * mb)));
      final j = sim.s.core.toJson()
        ..['rev'] = sim.s.core.rev + 1
        ..['simulated'] = false;
      if (j['files'] case [final Map<String, Object?> card]) {
        card['controls'] = ['open', 'verify'];
      }
      sim.fire(CoreSnapshot(Snapshot.fromJson(j)));
      final view = fileCard(sim.s.file(sample)!);
      expect([for (final a in view.actions) a.op], ['verify']);
      expect(view.status, isNot(contains('Update Lalia')));
      sim.fire(const FileAct(sample, 'open'));
      expect(sim.effects, isEmpty);
      expect(sim.s.dialog, isNull);
    });
  });
}
