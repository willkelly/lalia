import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:file_selector_platform_interface/file_selector_platform_interface.dart';
import 'package:flutter/foundation.dart'
    show TargetPlatform, debugDefaultTargetPlatformOverride;
import 'package:flutter/material.dart' show ButtonStyleButton, Text, ValueKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show integers, sampled;
import 'package:lalia/core/core.dart' show LocalCore, PostedFiles;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/appearance_io.dart';
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/desktop_files.dart' show desktopPaths;
import 'package:lalia/ui/keys.dart' show chatKeyHelp;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart' show Store;
import 'package:lalia/ui/theme_file.dart';

import 'support/app.dart' show byId, click, pumpApp;
import 'support/hegel.dart';
import 'support/player.dart' show Staged;
import 'support/screen_model.dart' show samplePane;
import 'support/sim.dart';
import 'support/voice.dart' show StagedVoice, inVoice;

AppearanceFile read(String text) =>
    AppearanceFile.read('window.lalia-layout', utf8.encode(text));

SharedLayout layout(List<Object> items) => SharedLayout.read(
  read(
    jsonEncode({
      'arrangement': 'strip',
      'columns': [
        for (final item in items)
          {
            'items': [
              if (item is String) {'part': item} else item,
            ],
          },
      ],
    }),
  ),
);

Matcher refused(String why) =>
    throwsA(isA<FormatException>().having((e) => e.message, 'reason', why));

const current = 'current-chat';
const newer = 'This layout needs a newer Lalia.';
const full = 'There isn’t room for this layout.';
const slot = {'slot': 7};

// The temporary files have real host paths, including the drive on Windows.
Future<void> _onHost(Future<void> Function() run) async {
  final before = debugDefaultTargetPlatformOverride;
  debugDefaultTargetPlatformOverride = switch (Platform.operatingSystem) {
    'windows' => TargetPlatform.windows,
    'macos' => TargetPlatform.macOS,
    _ => TargetPlatform.linux,
  };
  try {
    await run();
  } finally {
    debugDefaultTargetPlatformOverride = before;
  }
}

String _path(Directory root, String name) =>
    '${root.path}${Platform.pathSeparator}$name.lalia-layout';

class _Posts extends Staged implements PostedFiles {
  final reads = <FileUse>[];
  Uint8List? bytes;

  @override
  Future<Uint8List?> postedBytes(FileUse post) async {
    reads.add(post);
    return bytes;
  }
}

class _Chooser extends FileSelectorPlatform {
  _Chooser(this.ask);
  final Future<String?> Function(String) ask;

  @override
  Future<XFile?> openFile({
    List<XTypeGroup>? acceptedTypeGroups,
    String? initialDirectory,
    String? confirmButtonText,
  }) async {
    final path = await ask('open');
    return path == null ? null : XFile(path);
  }

  @override
  Future<FileSaveLocation?> getSaveLocation({
    List<XTypeGroup>? acceptedTypeGroups,
    SaveDialogOptions options = const SaveDialogOptions(),
  }) async {
    final path = await ask('save');
    return path == null ? null : FileSaveLocation(path);
  }
}

class _Profile extends Staged implements LocalCore {
  _Profile(this.stateFile);
  @override
  final String stateFile;
  static final local = 'a' * 64, network = '0' * 64, account = '2' * 64;
  static final dm = '@$account';
  File get choices => File(
    '$stateFile${Platform.pathSeparator}network-$network-$local.channels',
  );

  void frame(int rev, {bool complete = true, bool panes = false}) => out.add(
    Snapshot.fromJson({
      'rev': rev,
      'online': false,
      'network_id': network,
      'local_endpoint': local,
      if (panes) ...{'draft_database': '9' * 64, 'pane_layout': null},
      'direct_messages': true,
      'network_members': {local: '1' * 64, if (complete) 'b' * 64: account},
      'routes': <String, Object?>{},
      'chats': [if (complete) generalChannel.toJson()],
      'rows': [],
    }),
  );

  Store start({bool complete = true}) {
    final store = Store(this, clientId: 'window');
    frame(1, complete: complete);
    return store;
  }
}

void withdraw(Sim sim, String chat) {
  final core = sim.s.core;
  sim.fire(
    CoreSnapshot(
      Snapshot(
        rev: core.rev + 1,
        online: core.online,
        simulated: core.simulated,
        chats: core.chats.where((c) => c.id != chat).toList(),
        rows: const [],
      ),
    ),
  );
}

void main() {
  testWidgets(
    'choose a namesake by identity, copy and export while in a call',
    (tester) => _onHost(() async {
      final core = StagedVoice();
      final store = await pumpApp(tester, core: core);
      final one = '#native-${'1' * 64}', two = '#native-${'2' * 64}';
      core.out.add(
        Snapshot(
          rev: 1,
          online: true,
          networkId: 'a' * 64,
          localEndpoint: 'b' * 64,
          chats: [
            generalChannel,
            for (final id in [one, two])
              Chat(id: id, name: 'Walking', kind: 'channel', encrypted: true),
          ],
          defaultChat: '#general',
          rows: const [],
        ),
      );
      core.told.add(inVoice('#general', join: 7));
      await tester.pumpAndSettle();
      final root = Directory.systemTemp.createTempSync('layout-dialog-');
      addTearDown(() => root.deleteSync(recursive: true));
      final original = File(_path(root, 'window'));
      const source = '''{"arrangement":"strip","extra":42,"columns":[
       {"items":[{"part":"current-chat"}]},{"items":[{"slot":7}]},
       {"items":[{"part":"people"}]}]}''';
      original.writeAsStringSync(source);
      final messenger = tester.binding.defaultBinaryMessenger;
      final selector = FileSelectorPlatform.instance;
      void chooser(Future<String?> Function(String)? ask) {
        if (Platform.isWindows || Platform.isMacOS) {
          FileSelectorPlatform.instance = ask == null
              ? selector
              : _Chooser(ask);
        } else {
          messenger.setMockMethodCallHandler(
            desktopPaths,
            ask == null ? null : (call) => ask(call.method),
          );
        }
      }

      Future<void> choose(String label, File file) async {
        final button = tester.widget<ButtonStyleButton>(
          find.ancestor(
            of: find.text(label),
            matching: find.byWidgetPredicate((w) => w is ButtonStyleButton),
          ),
        );
        final requests = <String>[];
        chooser((method) async {
          requests.add(method);
          return file.path;
        });
        try {
          final chooseFile = button.onPressed;
          if (chooseFile is! Future<void> Function()) fail('Missing $label');
          await tester.runAsync(chooseFile);
        } finally {
          chooser(null);
        }
        await tester.pumpAndSettle();
        expect(requests, [
          if (label != 'Load again') label == 'Open a file' ? 'open' : 'save',
        ]);
      }

      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.text('Appearance'));
      await tester.pumpAndSettle();
      await click(tester, find.text('Appearance'));
      await tester.pumpAndSettle();
      expect(find.text('Changes apply this session only.'), findsOneWidget);
      final before = store.state.dialog;
      final latePath = Completer<String?>();
      var asked = 0;
      chooser((method) async {
        expect(method, 'open');
        return ++asked == 1 ? null : latePath.future;
      });
      try {
        await click(tester, find.text('Open a file'));
        await tester.pumpAndSettle();
        expect(store.state.dialog, same(before));
        expect(store.state.choosing, isFalse);
        await click(tester, find.text('Open a file'));
        expect(asked, 2);
        expect(store.state.choosing, isTrue);
        store.dispatch(const Escape());
        store.dispatch(const OpenSettings());
        store.dispatch(const OpenAppearance());
        final reopened = store.state.dialog;
        expect(reopened, isNot(same(before)));
        latePath.complete(original.path);
        await tester.pumpAndSettle();
        expect(store.state.dialog, same(reopened));
        expect(store.state.choosing, isFalse);
      } finally {
        chooser(null);
      }
      await choose('Open a file', original);
      expect(find.text('Changes apply this session only.'), findsOneWidget);
      original.deleteSync();
      expect(store.state.dialog, isNull);
      final empty = store.state.items.singleWhere((i) => i.slot == 7).chat;
      Finder option(String id) => find.byKey(ValueKey(('fill', empty, id)));
      String? label(String id) => tester
          .widget<Text>(
            find.descendant(of: option(id), matching: find.byType(Text)),
          )
          .data;
      expect(label(one), contains('Walking'));
      expect(label(two), contains('Walking'));
      expect(label(one), isNot(label(two)));
      final firstName = label(one);
      await tester.ensureVisible(option(two));
      await tester.pumpAndSettle();
      await click(tester, option(two));
      await tester.pumpAndSettle();
      final copy = File(_path(root, 'copy'));
      await choose('Save a copy', copy);
      expect(copy.readAsStringSync(), source);
      await tester.pump(const Duration(seconds: 5));
      await tester.pumpAndSettle();
      await choose('Save a copy', copy);
      expect(
        find.text('That name is taken. Choose another name.'),
        findsOneWidget,
      );
      expect(copy.readAsStringSync(), source);
      await click(tester, find.text('Keep'));
      await tester.pumpAndSettle();
      expect(store.state.activeSpace.layout!.file.bytes, utf8.encode(source));
      expect(store.state.items.singleWhere((i) => i.slot == 7).chat, two);
      expect(store.state.isOpen(one), isFalse);
      expect(store.state.slotChoices(), {one: firstName});
      await click(tester, byId('fold-people'));
      await tester.pumpAndSettle();
      expect(byId('show-people'), findsOneWidget);
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await tester.pumpAndSettle();
      final after = File(_path(root, 'after'));
      await choose('Save a copy', after);
      expect(after.readAsStringSync(), source);
      final export = File(_path(root, 'public'));
      await choose('Export my layout', export);
      expect(
        export.readAsBytesSync(),
        layout([
          current,
          {'slot': 1},
          {'part': 'people', 'collapsed': true},
        ]).file.bytes,
      );
      await click(tester, find.text('Undo'));
      await tester.pumpAndSettle();
      expect(store.state.activeSpace.layout, isNull);
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await tester.pumpAndSettle();
      await choose('Open a file', export);
      final strip = tester.getSize(byId('show-people'));
      await click(tester, find.text('Keep'));
      await tester.pumpAndSettle();
      expect(tester.getSize(byId('show-people')).width, strip.width);
      expect(store.state.exportLayout(), export.readAsBytesSync());
      final theme = File(
        '${root.path}${Platform.pathSeparator}one.lalia-theme',
      );
      final bytes = utf8.encode(
        '\uFEFF{"name":"One","future":9e90,'
        '"text":{"edge":"ragged","hyphens":false,"lines":1.6,"width":72,"future":1}}\r\n',
      );
      theme.writeAsBytesSync(bytes);
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await tester.pumpAndSettle();
      await choose('Open a file', theme);
      expect(store.state.themeTrial!.file.bytes, bytes);
      await click(tester, find.text('Keep'));
      await tester.pumpAndSettle();
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await tester.pumpAndSettle();
      theme.writeAsStringSync('{"name":"Two"}');
      final saved = File('${theme.path}.copy');
      await choose('Save a copy of the theme', saved);
      expect(File('${saved.path}.lalia-theme').readAsBytesSync(), bytes);
      await choose('Load again', theme);
      expect(store.state.themeTrial!.file.name, 'Two');
      await click(tester, find.text('Go back'));
      await tester.pumpAndSettle();
      expect(store.state.visibleTheme!.file.bytes, bytes);
      expect(store.state.themePath, theme.path);
      expect(store.state.exportLayout(), export.readAsBytesSync());
      expect(store.state.voice?.mine?.join, BigInt.from(7));
      expect(core.done, isEmpty);
    }),
  );

  testWidgets(
    'a trial retains the original bytes after losing the post or chat',
    (tester) async {
      final bytes = layout([current, 'people']).file.bytes;
      final named = NamedFile(
        name: 'window.lalia-layout',
        hash: 'a' * 64,
        size: bytes.length,
      );
      final use = FileUse(
        chat: '#general',
        item: 'post',
        part: 0,
        file: named,
        state: FileUseState.saved,
        savedPath: '/does/not/exist',
      );
      final core = _Posts()..bytes = bytes;
      final store = await pumpApp(tester, core: core);
      void frame(int rev, {bool denied = false, bool saved = true}) =>
          core.out.add(
            Snapshot(
              rev: rev,
              online: true,
              networkId: '1' * 64,
              localEndpoint: '2' * 64,
              chats: const [generalChannel],
              fileUses: [if (saved) use],
              rows: [
                Row(
                  chat: use.chat,
                  id: 'message',
                  eventId: use.item,
                  author: '3' * 64,
                  text: '',
                  status: 'received',
                  files: [named],
                ),
              ],
              extensions: {
                if (denied) 'denied_chats': [use.chat],
              },
            ),
          );
      Future<LayoutTrial> open() async {
        await tester.pumpAndSettle();
        await click(tester, find.text('Preview'));
        await tester.pumpAndSettle();
        expect(store.state.dialog, isNull);
        return store.state.trial!;
      }

      frame(1);
      store.dispatch(const SelectChat('#general'));
      final shown = await open();
      core.bytes = null;
      frame(2, saved: false);
      expect(shown.layout.file.bytes, bytes);
      await tester.pumpAndSettle();
      await click(tester, find.text('Keep'));
      expect(store.state.activeSpace.layout!.file.bytes, bytes);
      expect(core.reads, [use]);
      store.dispatch(const UndoLayout());
      core.bytes = bytes;
      frame(3);
      final again = await open();
      frame(4, denied: true);
      await tester.pumpAndSettle();
      expect(store.state.trial, same(again));
      expect(store.state.activeChat, startsWith('choose:'));
      store.dispatch(const Escape());
      store.dispatch(EndLayoutTrial(again, keep: true));
      expect(store.state.activeSpace.layout, isNull);
      expect(store.state.offersAppearance(use), isFalse);
      expect(core.reads, [use, use]);
    },
  );

  test(
    'save the source exactly; refuse links, replacement and large files',
    () => _onHost(() async {
      final root = Directory.systemTemp.createTempSync('layout-files-');
      addTearDown(() => root.deleteSync(recursive: true));
      final path = _path(root, 'local');
      final source = utf8.encode(
        ' { "arrangement": "strip", "future": 99 } \n',
      );
      final failure = FileSystemException('Disk full', path);
      await expectLater(
        writeNewFile(File(path), (file) async {
          await file.writeAsString('partial');
          throw failure;
        }),
        throwsA(same(failure)),
      );
      expect(File(path).existsSync(), isFalse);
      await saveAppearance(path, AppearanceKind.layout, source);
      expect((await readAppearance(path)).bytes, source);
      await expectLater(
        saveAppearance(path, AppearanceKind.layout, utf8.encode('{}')),
        throwsFormatException,
      );
      expect(File(path).readAsBytesSync(), source);
      if (!Platform.isWindows) {
        final link = Link(_path(root, 'link'))..createSync(path);
        await expectLater(readAppearance(link.path), throwsFormatException);
      }
      File(path).writeAsBytesSync(Uint8List(AppearanceFile.limit + 1));
      await expectLater(
        readAppearance(path),
        refused('This file is larger than 64 KB.'),
      );
    }),
  );

  test(
    'a layout is bound to the post, part, name, hash and size across saves',
    () {
      final sim = Sim();
      const named = NamedFile(
        hash: 'abcd',
        size: 7,
        name: 'sample.lalia-layout',
      );
      FileUse saved({
        String path = '/saved/sample.lalia-layout',
        NamedFile file = named,
      }) => FileUse(
        chat: '#general',
        item: 'post',
        part: 0,
        file: file,
        state: FileUseState.saved,
        savedPath: path,
      );
      final use = saved();
      void frame(FileUse now, {bool post = true}) {
        sim.fire(
          CoreSnapshot(
            Snapshot(
              rev: sim.s.core.rev + 1,
              online: true,
              simulated: true,
              chats: sim.s.core.chats,
              fileUses: [now],
              rows: [
                if (post)
                  const Row(
                    chat: '#general',
                    id: 'message',
                    eventId: 'post',
                    author: 'sam',
                    text: '',
                    status: 'received',
                    files: [named],
                  ),
              ],
            ),
          ),
        );
      }

      frame(use);
      expect(sim.s.offersAppearance(use), isTrue);
      sim.fire(OpenAppearance(post: use));
      final open = sim.s.dialog;
      if (open is! AppearanceDialog) fail('Expected a layout preview');
      frame(saved(path: '/different'));
      expect(sim.s.dialog, same(open));
      expect(sim.s.offersAppearance(use), isTrue);
      frame(
        saved(
          file: const NamedFile(
            hash: 'dcba',
            size: 7,
            name: 'sample.lalia-layout',
          ),
        ),
      );
      expect(sim.s.offersAppearance(use), isFalse);
      frame(use, post: false);
      expect(sim.s.offersAppearance(use), isFalse);
      expect(sim.s.dialog, isA<StatusDialog>());
      sim.fire(const Escape());
      sim.fire(OpenAppearance(post: use));
      expect(sim.s.dialog, isA<StatusDialog>());
    },
  );

  test('only one try at a time, with separate Undo for theme and layout', () {
    final sim = Sim();
    final original = layout([current, 'people']);
    final other = layout(['chat-list', current]);
    final theme = SharedTheme.read(
      AppearanceFile.read('one.lalia-theme', utf8.encode('{}')),
    );
    sim.fire(UseLayout(LayoutPreview(sim.s, original)));
    sim.fire(UseTheme(theme, tryFirst: false));
    sim.fire(UseLayout(LayoutPreview(sim.s, other), tryFirst: true));
    final staleLayout = sim.s.trial!;
    sim.fire(UseTheme(theme));
    expect(sim.s.trial, isNull);
    expect(sim.s.activeSpace.layout, same(original));
    final staleTheme = sim.s.themeTrial!;
    sim.fire(staleLayout.finish(true));
    expect(sim.s.themeTrial, same(staleTheme));
    sim.fire(UseLayout(LayoutPreview(sim.s, other), tryFirst: true));
    sim.fire(staleTheme.finish(true));
    expect(sim.s.themeTrial, isNull);
    expect(sim.s.activeSpace.layout, same(other));
    sim.fire(const Escape());
    sim.fire(const UndoTheme());
    expect(sim.s.visibleTheme, isNull);
    expect(sim.s.activeSpace.layout, same(original));
    sim.fire(const UndoLayout());
    expect(sim.s.activeSpace.layout, isNull);
  });

  test('a change of profile returns to the layout before the try', () {
    final sim = Sim();
    final original = layout([current, 'people']);
    sim.fire(UseLayout(LayoutPreview(sim.s, original)));
    final theme = SharedTheme.read(
      AppearanceFile.read('one.lalia-theme', utf8.encode('{}')),
    );
    sim.fire(UseTheme(theme, path: '/one.lalia-theme', tryFirst: false));
    expect(sim.s.canUndoTheme, isTrue);
    final before = SavedWindow.capture(sim.s)!;
    final other = layout(['chat-list', current]);
    sim.fire(UseLayout(LayoutPreview(sim.s, other), tryFirst: true));
    expect(sim.s.activeSpace.layout, same(other));
    final core = sim.s.core;
    sim.fire(
      CoreSnapshot(
        Snapshot(
          rev: core.rev + 1,
          simulated: core.simulated,
          online: core.online,
          localEndpoint: 'f' * 64,
          chats: core.chats,
          rows: core.rows,
        ),
      ),
    );
    expect(sim.s.channelScope, isNot(core.identity));
    expect(sim.s.visibleTheme, isNull);
    expect(sim.s.themePath, isNull);
    expect(sim.s.canUndoTheme, isFalse);
    expect(sim.s.trial, isNull);
    expect(sim.s.activeSpace.layout, same(original));
    expect(SavedWindow.capture(sim.s)!.json, before.json);
  });

  test('a second trial keeps the original return point and earlier Undo', () {
    final sim = Sim();
    final original = layout([current, 'people']);
    sim.fire(UseLayout(LayoutPreview(sim.s, original)));
    sim.fire(ToggleSide(original, 'people'));
    final before = SavedWindow.capture(sim.s)!;
    for (final keep in [false, true]) {
      sim.fire(
        UseLayout(
          LayoutPreview(sim.s, layout([current, slot])),
          tryFirst: true,
        ),
      );
      final first = sim.s.trial!;
      final second = layout(['chat-list', current]);
      sim.fire(UseLayout(LayoutPreview(sim.s, second), tryFirst: true));
      sim.fire(EndLayoutTrial(first, keep: true));
      expect(sim.s.trial!.layout, same(second));
      sim.fire(ToggleSide(second, 'chat-list'));
      expect(SavedWindow.capture(sim.s)!.json, before.json);
      expect(SavedWindow.capture(sim.s)!.folds, before.folds);
      expect(sim.s.canUndoLayout, isFalse);
      sim.fire(EndLayoutTrial(sim.s.trial!, keep: keep));
      if (keep) {
        expect(sim.s.activeSpace.layout!.folded('chat-list'), isTrue);
        sim.fire(const UndoLayout());
      }
      expect(sim.s.activeSpace.layout!.folded('people'), isTrue);
      expect(SavedWindow.capture(sim.s)!.json, before.json);
      expect(sim.s.canUndoLayout, !keep);
      if (!keep) {
        sim.fire(const UndoLayout());
        expect(sim.s.activeSpace.layout, isNull);
        sim.fire(UseLayout(LayoutPreview(sim.s, original)));
        sim.fire(ToggleSide(original, 'people'));
      }
    }
    sim.fire(const ResetLayout());
    expect(sim.s.activeSpace.layout, isNull);
  });

  test(
    'a trial keeps the saved window, folds, last chat and pane checkpoint together',
    () async {
      final root = Directory.systemTemp.createTempSync('layout-');
      addTearDown(() => root.deleteSync(recursive: true));
      final profile = _Profile(root.path);
      final store = profile.start();
      expect(await store.flushDrafts(), isTrue);
      await store.flushChannelPreferences();
      profile.frame(2, panes: true);
      store.dispatch(SelectChat(_Profile.dm));
      final original = layout([current, 'people']);
      store.dispatch(UseLayout(LayoutPreview(store.state, original)));
      store.dispatch(ToggleSide(original, 'people'));
      Future<ChannelPreferences> saved() async {
        await store.flushChannelPreferences();
        expect(store.channelError, isNull);
        return readChoices(profile.choices.readAsStringSync()).choices;
      }

      final before = await saved();
      expect(before.lastChat, _Profile.dm);
      expect(before.window!.folds, {'0:people': true});
      final panes = store.state.checkpointPanes({})!;
      expect(panes.focus, _Profile.dm);
      final file = layout(['chat-list', current]);
      for (final keep in [false, true]) {
        store.dispatch(
          UseLayout(LayoutPreview(store.state, file), tryFirst: true),
        );
        store.dispatch(const SelectChat('#general'));
        store.dispatch(ToggleSide(file, 'chat-list'));
        store.dispatch(SetFilmVolume(store.state.channelScope, keep ? 36 : 37));
        expect(store.state.activeChat, '#general');
        final during = await saved();
        expect(during.filmVolume, keep ? 36 : 37);
        expect(during.lastChat, before.lastChat);
        expect(during.window!.json, before.window!.json);
        expect(during.window!.folds, before.window!.folds);
        expect(store.state.checkpointPanes({})!.toJson(), panes.toJson());
        store.dispatch(EndLayoutTrial(store.state.trial!, keep: keep));
        final after = await saved();
        final chat = keep ? '#general' : _Profile.dm;
        expect(after.lastChat, chat);
        expect(store.state.checkpointPanes({})!.focus, chat);
        expect(after.window!.json, SavedWindow.capture(store.state)!.json);
        expect(
          after.window!.folds,
          keep ? {'0:chat-list': true} : before.window!.folds,
        );
      }
      await store.close();
      await profile.close();
    },
  );
  test('a queued Use expires on cancel, even on reopening the same file', () {
    final sim = Sim()
      ..fire(const OpenSettings())
      ..fire(const OpenAppearance());
    final first = sim.s.dialog;
    if (first is! AppearanceDialog) fail('Expected Appearance');
    final cancelled = LayoutPreview(sim.s, layout([current, slot]));
    sim.fire(const Escape());
    sim.fire(UseLayout(cancelled));
    expect(sim.s.activeSpace.layout, isNull);
    expect(sim.s.canUndoLayout, isFalse);
    sim.fire(const OpenSettings());
    sim.fire(const OpenAppearance());
    final reopened = LayoutPreview(sim.s, cancelled.layout);
    sim.fire(UseLayout(cancelled));
    expect(sim.s.activeSpace.layout, isNull);
    sim.fire(UseLayout(reopened));
    expect(sim.s.activeSpace.layout, isNotNull);
  });
  test(
    'only Use or Reset replaces a future window; other choices save',
    () async {
      const future = r'{ "later": [123456789012345678901234, "\"},"] }';
      for (final action in ['Use', 'Reset', 'volume']) {
        final root = Directory.systemTemp.createTempSync('layout-');
        addTearDown(() => root.deleteSync(recursive: true));
        final profile = _Profile(root.path);
        profile.choices.writeAsStringSync('{"windo\\u0077":$future,"extra":1}');
        final store = profile.start();
        expect(await store.flushDrafts(), isTrue);
        await store.flushChannelPreferences();
        if (action == 'Use') {
          store.dispatch(
            UseLayout(LayoutPreview(store.state, layout([current, 'people']))),
          );
        } else if (action == 'Reset') {
          store.dispatch(const ResetLayout());
        }
        await store.flushChannelPreferences();
        store.dispatch(SetFilmVolume(store.state.channelScope, 36));
        if (action != 'volume') store.dispatch(const SelectChat('#general'));
        await store.flushChannelPreferences();
        expect(store.channelError, isNull);
        await store.close();
        await profile.close();
        final text = profile.choices.readAsStringSync();
        expect(text.contains(future), action == 'volume');
        expect(readChoices(text).fields['extra'], 1);
        final next = _Profile(root.path);
        final again = next.start();
        expect(await again.flushDrafts(), isTrue);
        await again.flushChannelPreferences();
        expect(again.state.channelPrefs.filmVolume, 36);
        if (action != 'volume') {
          expect(again.state.channelPrefs.lastChat, '#general');
        }
        expect(again.state.activeSpace.layout != null, action == 'Use');
        await again.close();
        await next.close();
      }
    },
  );

  test(
    'a refused window does not travel with the next volume change',
    () async {
      final root = Directory.systemTemp.createTempSync('window-refused-');
      addTearDown(() => root.deleteSync(recursive: true));
      final profile = _Profile(root.path);
      final store = profile.start();
      try {
        expect(await store.flushDrafts(), isTrue);
        await store.flushChannelPreferences();
        store.dispatch(const SelectChat('#general'));
        await store.flushChannelPreferences();
        final saved = profile.choices.readAsBytesSync();
        profile.choices.deleteSync();
        final obstruction = Directory(profile.choices.path)..createSync();
        store.dispatch(
          UseLayout(LayoutPreview(store.state, layout([current, 'people']))),
        );
        await store.flushChannelPreferences();
        expect(store.channelError, contains('session only'));
        expect(store.state.activeSpace.layout, isNotNull);
        expect(store.state.channelPrefs.window, isNull);
        obstruction.deleteSync();
        profile.choices.writeAsBytesSync(saved);
        store.dispatch(SetFilmVolume(store.state.channelScope, 42));
        await store.flushChannelPreferences();
        expect(store.channelError, isNull);
        final loaded = readChoices(profile.choices.readAsStringSync()).choices;
        expect(loaded.window, isNull);
        expect(loaded.lastChat, '#general');
        expect(loaded.filmVolume, 42);
      } finally {
        await store.close();
        await profile.close();
      }
    },
  );

  test(
    'a dialog delays restart; a late channel and an unwritten DM return',
    () async {
      final root = Directory.systemTemp.createTempSync('layout-');
      addTearDown(() => root.deleteSync(recursive: true));
      final first = _Profile(root.path);
      final store = first.start();
      expect(await store.flushDrafts(), isTrue);
      await store.flushChannelPreferences();
      store.dispatch(SelectChat(_Profile.dm));
      expect(store.state.activeChat, _Profile.dm);
      store.dispatch(
        UseLayout(
          LayoutPreview(
            store.state,
            layout([current, slot]),
            choices: {7: '#general'},
          ),
        ),
      );
      await store.flushChannelPreferences();
      final saved = SavedWindow.capture(store.state)!.json;
      await store.close();
      await first.close();
      final next = _Profile(root.path);
      final again = next.start(complete: false);
      again.dispatch(const OpenSettings());
      expect(await again.flushDrafts(), isTrue);
      await again.flushChannelPreferences();
      expect(again.state.dialog, isA<SettingsDialog>());
      expect(again.state.activeSpace.layout, isNull);
      again.dispatch(const Escape());
      expect(
        again.state.items.map((i) => i.chat),
        everyElement(startsWith('choose:')),
      );
      expect(SavedWindow.capture(again.state)?.json, saved);
      next.frame(2);
      expect(again.state.activeChat, _Profile.dm);
      expect(again.state.isOpen('#general'), isTrue);
      next.frame(3, complete: false);
      expect(again.state.isOpen('#general'), isFalse);
      expect(again.state.isOpen(_Profile.dm), isFalse);
      again.dispatch(SetFilmVolume(again.state.channelScope, 75));
      await again.flushChannelPreferences();
      expect(
        readChoices(next.choices.readAsStringSync()).choices.window?.json,
        saved,
      );
      next.frame(4);
      expect(again.state.activeChat, _Profile.dm);
      expect(again.state.isOpen('#general'), isTrue);
      await again.close();
      await next.close();
    },
  );

  test(
    'appearance files are bounded bytes, with one-line untrusted claims',
    () {
      final text = jsonEncode({
        'name': 'A\nB',
        'by': '\u2069Mia',
        'more': '🌱',
      });
      final bytes = utf8.encode(text);
      final file = AppearanceFile.read('spring.lalia-theme', bytes);
      bytes[0] = 0;
      expect(file.kind, AppearanceKind.theme);
      expect(file.name, 'A B');
      expect(file.by, 'Mia');
      expect(file.bytes, utf8.encode(text));
      expect(() => file.bytes[0] = 0, throwsUnsupportedError);
      expect(
        () => AppearanceFile.read('chat.json', bytes),
        throwsFormatException,
      );
      expect(
        () => AppearanceFile.read('x.lalia-layout', Uint8List.fromList([255])),
        throwsFormatException,
      );
      final limit = '${' ' * (AppearanceFile.limit - 2)}{}';
      expect(read(limit).bytes.length, AppearanceFile.limit);
      expect(() => read(' $limit'), refused('This file is larger than 64 KB.'));
      expect(
        () => read('{\r\n"name": "a",\n}'),
        refused('Invalid JSON on line 3.'),
      );
      expect(() => read('[]'), throwsFormatException);
      expect(
        () => read(r'{"x":[{"part":1,"\u0070art":2}]}'),
        refused('A field is given twice.'),
      );
      expect(read(r'{"x":"\"{ }","y":[{"x":1},{"x":2}]}').fields['x'], '"{ }');
    },
  );

  test(
    'parts, widths and stacks are checked before offering a fixed strip',
    () {
      final file = SharedLayout.read(
        read('''{
      "arrangement":"strip",
      "columns":[
        {"items":[{"part":"chat-list"}]},
        {"width":"wide","items":[{"part":"current-chat","collapsed":true}]},
        {"width":"half","items":[{"part":"people"},{"part":"voice","collapsed":true},{"part":"notes"}]},
        {"width":"full","items":[{"part":"mentions"},{"part":"files"}]}
      ]}'''),
      );
      expect(file.columns.map((c) => c.width), [
        ColumnWidth.automatic,
        ColumnWidth.wide,
        ColumnWidth.half,
        ColumnWidth.full,
      ]);
      expect(file.correction, 'The current chat was unfolded.');
      expect(file.columns[1].items.single.collapsed, isFalse);
      expect(file.columns[2].items[1].collapsed, isTrue);
      final sim = Sim();
      final before = sim.json;
      expect(() => LayoutPreview(sim.s, file), refused(newer));
      expect(() => layout(['unknown']), refused(newer));
      expect(
        () => SharedLayout.read(read('{"arrangement":"circle"}')),
        refused(newer),
      );
      for (final col in [
        '{}',
        '{"items":[]}',
        '{"items":[1,2,3,4]}',
        '{"items":[{"part":"people"}],"width":2}',
        '{"items":[{"slot":1,"collapsed":0}]}',
      ]) {
        expect(
          () => SharedLayout.read(
            read('{"arrangement":"strip","columns":[$col]}'),
          ),
          throwsFormatException,
        );
      }
      expect(sim.json, before);
    },
  );

  test('exact extension keys, duplicate places and ambiguous labels', () {
    final ext = {
      'publisher': 'a' * 64,
      'package': 'calendar',
      'instance': 'home',
    };
    final namesake = {...ext, 'publisher': 'b' * 64};
    final both = layout([current, ext, namesake]);
    expect(
      both.columns[1].items.single.key,
      'extension:${'a' * 64}:calendar:home',
    );
    expect(() => LayoutPreview(Sim().s, both), refused(newer));
    for (final bad in <List<Object>>[
      [current, current],
      [slot, slot],
      [ext, ext],
      [
        {'slot': 0},
      ],
      [
        {'slot': 1.2},
      ],
      [
        {'part': 'notes', 'slot': 1},
      ],
      [
        {...ext, 'part': 'voice'},
      ],
      [
        {'instance': 'home'},
      ],
      [
        {...ext, 'publisher': 'c' * 63},
      ],
      [
        {...ext, 'package': '../run'},
      ],
      [
        {...ext, 'instance': 'A'},
      ],
    ]) {
      expect(() => layout(bad), throwsFormatException, reason: '$bad');
    }
  });

  test('mandatory current chat and retained spaces count toward 32', () {
    SharedLayout many(int n) => layout([
      for (var i = 1; i <= n; i++) {'slot': i},
    ]);
    final sim = Sim();
    final fits = many(31);
    expect(fits.correction, 'A place for the current chat was added.');
    expect(LayoutPreview(sim.s, fits).chats.length, 32);
    expect(() => many(32), refused(full));
    sim.run(const SelectChat('#dev', beside: true));
    sim.run(const MoveColumn(1));
    final before = sim.json;
    expect(() => LayoutPreview(sim.s, fits), refused(full));
    expect(sim.json, before);
    sim.run(UseLayout(LayoutPreview(sim.s, many(30))));
    expect(sim.s.items.map((i) => i.chat).toSet(), hasLength(32));
    sim.run(const SelectChat('@mira', beside: true));
    expect(sim.s.lastError, 'There isn’t room for this layout.');
    expect(sim.s.items, hasLength(32));
  });

  test(
    'explicit choices win, other spaces stay, and navigation follows identity',
    () {
      final sim = Sim()
        ..run(const SelectChat('#dev', beside: true))
        ..run(const FocusItem('#dev'))
        ..run(const MoveColumn(1));
      final file = layout([
        'chat-list',
        current,
        slot,
        {'slot': 2},
        'people',
      ]);
      final other = sim.s.spaces.first.toJson();
      final preview = LayoutPreview(
        sim.s,
        file,
        choices: {7: '#dev', 2: '#general'},
      );
      expect(preview.chats, {0: null, 7: '#dev', 2: null});
      sim.run(UseLayout(preview));
      expect(sim.s.spaces.first.toJson(), other);
      expect(sim.s.name(sim.s.activeChat!), 'Choose a chat');
      sim.run(const SelectChat('#dev'));
      expect(sim.s.activeItem!.slot, 7);
      sim.run(const SelectChat('@mira'));
      expect(sim.s.activeItem!.slot, 0);
      expect(sim.s.activeChat, '@mira');
      expect(sim.s.isOpen('#dev'), isTrue);
      sim.run(const SelectChat('#general'));
      expect(sim.s.space, 0);
      expect(sim.s.spaces.first.toJson(), other);
    },
  );

  test('Save a copy preserves source; exported places have no bindings', () {
    const source = '''{"name":"From Pat","arrangement":"strip","future":9,
      "columns":[{"items":[{"part":"current-chat"}]},
      {"width":"wide","items":[{"slot":99,"unknown":true}]}]}''';
    final file = SharedLayout.read(read(source));
    Uint8List export(String chat) {
      final sim = Sim()..type('#general', 'unsent');
      sim.run(UseLayout(LayoutPreview(sim.s, file, choices: {99: chat})));
      expect(sim.s.isOpen(chat), isTrue);
      expect(sim.s.activeSpace.layout!.file.bytes, utf8.encode(source));
      return sim.s.exportLayout();
    }

    final bytes = export('#dev');
    expect(export('@mira'), bytes);
    expect(jsonDecode(utf8.decode(bytes)), {
      'arrangement': 'strip',
      'columns': [
        {
          'items': [
            {'part': current},
          ],
        },
        {
          'width': 'wide',
          'items': [
            {'slot': 1},
          ],
        },
      ],
    });
  });

  test('invalidated preview cannot apply or retain a withdrawn choice', () {
    final sim = Sim();
    final file = layout([current, slot]);
    final shown = LayoutPreview(sim.s, file, choices: {7: '#dev'});
    withdraw(sim, '#dev');
    expect(shown.current(sim.s), isFalse);
    sim.fire(UseLayout(shown));
    expect(sim.s.canUndoLayout, isFalse);
    final fresh = LayoutPreview(sim.s, file, choices: shown.chats);
    expect(fresh.chats[7], isNull);
    sim.fire(UseLayout(fresh));
    expect(sim.s.activeSpace.layout, file);
    withdraw(sim, '#general');
    expect(sim.s.name(sim.s.activeChat!), 'Choose a chat');
    expect(sim.s.isOpen('#general'), isFalse);
    sim.fire(const UndoLayout());
    expect(sim.s.isOpen('#general'), isFalse);
  });

  test(
    'Undo restores a stack and scroll place, keeping new edits and unread',
    () {
      final sim = Sim()
        ..run(const SelectChat('#dev', beside: true))
        ..run(const StackColumn('#dev', under: '#general'))
        ..run(const FocusItem('#dev'))
        ..run(const CycleWidth('#dev'))
        ..type('#dev', 'first');
      final before = sim.s.activeSpace.toJson();
      sim.conv('#dev')
        ..atEnd = false
        ..at = 'around';
      const anchor = (id: 'here', top: -7);
      sim.run(
        UseLayout(
          LayoutPreview(sim.s, layout([current, 'people'])),
          anchors: const {'#dev': anchor},
        ),
      );
      sim.type('#dev', 'newer');
      sim.conv('#dev').toLatest();
      sim.conv('#general').unread = 13;
      sim.run(const UndoLayout());
      expect(sim.s.activeSpace.toJson(), before);
      expect(sim.s.activeChat, '#dev');
      expect(sim.conv('#dev').draft, 'newer');
      expect(sim.conv('#dev').at, 'around');
      expect(sim.conv('#dev').restoreAnchor, anchor);
      expect(sim.conv('#general').unread, 13);
      expect(sim.s.canUndoLayout, isFalse);
    },
  );

  test('second Use and Reset each offer just one Undo', () {
    final sim = Sim();
    final first = layout([current, 'people']);
    final second = layout(['mentions', current, 'chat-list']);
    sim.run(UseLayout(LayoutPreview(sim.s, first)));
    sim.run(UseLayout(LayoutPreview(sim.s, second)));
    sim.run(const UndoLayout());
    expect(sim.s.activeSpace.layout, first);
    expect(sim.s.canUndoLayout, isFalse);
    sim.run(const ResetLayout());
    expect(sim.s.activeSpace.layout, isNull);
    sim.run(const UndoLayout());
    expect(sim.s.activeSpace.layout, first);
  });

  test('folds follow Use, Export and restart without replacing Undo', () {
    final sim = Sim();
    final file = layout([
      'chat-list',
      current,
      slot,
      'files',
      'mentions',
      {'part': 'people', 'collapsed': true},
    ]);
    final bytes = file.file.bytes.toList();
    sim.run(UseLayout(LayoutPreview(sim.s, file, choices: {7: '#dev'})));
    SharedLayout active() => sim.s.activeSpace.layout!;
    expect(active().folded('people'), isTrue);
    final help = chatKeyHelp(TargetPlatform.linux, layout: active());
    for (final name in ['chat list', 'files', 'mentions', 'people']) {
      expect(help, contains('Fold or show $name'));
    }
    expect(help, isNot(contains('Fold or show current')));
    sim.type('#general', 'still writing');
    for (final part in ['people', 'chat-list', 'files', 'mentions']) {
      final change = ToggleSide(active(), part);
      sim.run(change);
      final after = active();
      sim.run(change);
      expect(active(), same(after));
      expect(active().folded(part), part != 'people');
      expect(sim.s.activeChat, '#general');
      expect(sim.s.conv('#general').draft, 'still writing');
    }
    expect(active().file.bytes, bytes);
    sim.run(ToggleSide(active(), current));
    expect(active().folded(current), isFalse);
    expect(
      () => LayoutPreview(
        sim.s,
        layout([
          current,
          {...slot, 'collapsed': true},
        ]),
      ),
      refused(newer),
    );
    final saved = SavedWindow.capture(sim.s)!;
    expect(saved.folds, {
      '0:people': false,
      '0:chat-list': true,
      '0:files': true,
      '0:mentions': true,
    });
    final prefs = readChoices(
      writeChoices({}, ChannelPreferences(window: saved)),
    );
    final edited = prefs.encode(
      prefs.choices.copyWith(variableWidth: true),
      replaceWindow: false,
    );
    final again = Sim()
      ..run(RestoreWindow(readChoices(edited).choices.window!));
    expect(again.s.activeSpace.layout!.file.bytes, bytes);
    expect(again.s.activeSpace.layout!.folded('mentions'), isTrue);
    expect(again.s.activeSpace.layout!.folded('people'), isFalse);
    expect(SavedWindow.capture(again.s)!.json, saved.json);
    final damaged = SavedWindow.read(
      saved.json,
      folds: {
        '0:people': 0,
        '0:mentions': true,
        '0:unknown': true,
        '1:chat-list': true,
      },
    )!;
    expect(damaged.folds, {'0:mentions': true});
    final original = Sim()..run(RestoreWindow(damaged));
    expect(original.s.activeSpace.layout!.folded('people'), isTrue);
    expect(original.s.activeSpace.layout!.folded('chat-list'), isFalse);
    final exported = sim.s.exportLayout();
    expect(utf8.decode(exported), isNot(contains('windowFolds')));
    final copy = SharedLayout.read(
      AppearanceFile.read('export.lalia-layout', exported),
    );
    sim.run(UseLayout(LayoutPreview(sim.s, copy)));
    expect(sim.s.exportLayout(), exported);
    expect(SavedWindow.capture(sim.s)!.folds, isEmpty);
    sim.run(ToggleSide(active(), 'mentions'));
    expect(active().folded('mentions'), isFalse);
    sim.run(const UndoLayout());
    expect(active().folded('mentions'), isTrue);
    expect(sim.s.isOpen('#dev'), isTrue);
    sim.run(const ResetLayout());
    expect(sim.s.activeSpace.layout, isNull);
    final reset = readChoices(
      prefs.encode(const ChannelPreferences(), replaceWindow: true),
    );
    expect(reset.fields['windowFolds'], isEmpty);
    sim.run(const UndoLayout());
    expect(active().folded('files'), isTrue);

    // Closing the ordinary space before a layout renumbers its overrides.
    final spaces = Sim()
      ..run(const SelectChat('#dev', beside: true))
      ..run(const MoveColumn(1));
    final side = layout([current, 'people']);
    spaces.run(UseLayout(LayoutPreview(spaces.s, side)));
    spaces.run(ToggleSide(side, 'people'));
    expect(SavedWindow.capture(spaces.s)!.folds, {'1:people': true});
    spaces.run(const CloseItem('#dev'));
    expect(SavedWindow.capture(spaces.s)!.folds, {'0:people': true});
    spaces.run(UseLayout(LayoutPreview(spaces.s, side)));
    expect(SavedWindow.capture(spaces.s)!.folds, isEmpty);
  });

  test('the saved window keeps slots and spaces but no pages or undo', () {
    final sim = Sim();
    final file = layout([current, slot, 'people', 'chat-list']);
    sim.run(UseLayout(LayoutPreview(sim.s, file)));
    sim.run(const SelectChat('@mira', beside: true));
    sim.run(const MoveColumn(1));
    expect(sim.s.activeChat, '#general');
    expect(sim.s.space, 1);
    sim.run(const SwitchSpace(-1));
    final empty = sim.s.activeSpace.currentSlot!.chat;
    sim.run(FillSlot(empty, '#general'));
    expect(sim.s.activeSpace.currentSlot!.chat, empty);
    sim.run(FillSlot(empty, '#dev'));
    sim.run(const CycleWidth('#dev'));
    sim.type('#dev', 'my private draft');
    sim.run(const ShowPage(samplePane));
    final saved = SavedWindow.capture(sim.s)!;
    final text = writeChoices(const {
      'future': 34,
    }, ChannelPreferences(window: saved));
    expect(text, isNot(contains('my private draft')));
    expect(text, isNot(contains(samplePane)));
    final loaded = readChoices(text);
    final again = Sim()..run(RestoreWindow(loaded.choices.window!));
    expect(SavedWindow.capture(again.s)?.json, saved.json);
    expect(again.s.activeSpace.layout!.file.bytes, file.file.bytes);
    expect(again.s.canUndoLayout, isFalse);
    expect(again.s.place('#general')?.space, 1);
    expect(
      again.s.items.where((i) => i.slot == 7).single.chat,
      startsWith('choose:'),
    );
    withdraw(again, '#dev');
    again.fire(RestoreWindow(loaded.choices.window!));
    expect(again.s.activeSpace.currentSlot!.chat, startsWith('choose:'));
    expect(again.s.isOpen('#dev'), isFalse);
    final cleared = readChoices(
      writeChoices(loaded.fields, loaded.choices.copyWith(window: (null,))),
    );
    expect(cleared.choices.window, isNull);
    expect(cleared.fields['future'], 34);
    final future = {...saved.json, 'later': true};
    final unknown = readChoices(jsonEncode({'window': future}));
    expect(unknown.choices.window, isNull);
    expect(
      readChoices(
        writeChoices(unknown.fields, unknown.choices),
      ).fields['window'],
      future,
    );
    expect(
      () => writeChoices(unknown.fields, loaded.choices),
      throwsFormatException,
    );
  });

  test('pages open in their own column; a search hit visits the chat', () {
    final sim = Sim()..receive('@mira', 'one', 'tea');
    final hit = sim.rows('@mira').last;
    final file = layout([current, slot]);
    sim.run(UseLayout(LayoutPreview(sim.s, file, choices: {7: '#dev'})));
    sim.run(const ViewportChanged(fit: 1, lines: 24));
    sim.run(const FilmNamed('River'));
    sim.s.files = const FilesUi(isOn: true);
    for (final (page, event) in const [
      (filmPane, ShowPage(filmPane)),
      (samplePane, ShowPage(samplePane)),
      (allFilesPane, OpenFiles(allFilesPane)),
    ]) {
      sim.fire(const FocusItem('#dev'));
      sim.fire(event);
      expect(sim.s.activeChat, page);
      expect(sim.s.activeItem!.slot, isNull);
      expect(sim.s.visible(page), isTrue);
      expect(sim.s.activeSpace.currentSlot!.chat, '#general');
      expect(sim.s.isOpen('#dev'), isTrue);
    }
    sim.fire(const FocusItem('#dev'));
    sim.fire(const OpenPicker());
    sim.fire(OpenFound(hit));
    expect(sim.s.activeChat, '@mira');
    expect(sim.s.activeItem!.slot, 0);
    expect(sim.s.isOpen('#dev'), isTrue);
    expect(sim.s.items, hasLength(5));
  });

  property('places stay unique, focus stays live and drafts keep their owner', (
    tc,
  ) {
    final sim = Sim()
      ..run(const SelectChat('#dev', beside: true))
      ..run(const MoveColumn(1));
    final drafts = <String, String>{};
    final file = layout([current, slot, 'people']);
    final n = tc.draw(integers(min: 4, max: 36));
    for (var i = 0; i < n; i++) {
      final state = sim.s;
      final id = tc.draw(sampled(['#general', '#dev', '@mira', '@noah']));
      switch (tc.draw(integers(min: 0, max: 14))) {
        case 0:
          sim.fire(UseLayout(LayoutPreview(state, file, choices: {7: id})));
        case 1:
          sim.fire(const UndoLayout());
        case 2:
          sim.fire(SwitchSpace(state.space == 0 ? 1 : -1));
        case 3:
          sim.fire(CloseItem(id));
        case 4:
          if (state.listed(id)) sim.fire(SelectChat(id));
        case 5:
          final chat = state.activeChat;
          if (chat != null && state.listed(chat)) {
            drafts[chat] = 'line $i';
            sim.fire(DraftChanged(chat, drafts[chat]!, 0, 0));
          }
        case 6:
          if (state.listed(id)) withdraw(sim, id);
        case 7:
          sim.fire(FocusItem(id));
        case 8:
          sim.fire(const ResetLayout());
        case 9:
          if (state.listed(id)) sim.fire(SelectChat(id, beside: true));
        case 10:
          sim.fire(const Consume());
        case 11:
          sim.fire(MoveColumn(state.space == 0 ? 1 : -1));
        case 12:
          if (SavedWindow.capture(state) case final saved?) {
            sim.fire(
              RestoreWindow(SavedWindow.read(saved.json, folds: saved.folds)!),
            );
          }
        case 13:
          sim.fire(ViewportChanged(fit: state.narrow ? 2 : 1, lines: 40));
        case 14:
          if (state.activeSpace.layout case final layout?) {
            final folded = layout.folded('people');
            sim.fire(ToggleSide(layout, 'people'));
            expect(sim.s.activeSpace.layout!.folded('people'), !folded);
            expect(sim.s.activeChat, state.activeChat);
          }
      }
      final s = sim.s;
      expect(s.items.map((i) => i.chat).toSet(), hasLength(s.items.length));
      if (s.items.isNotEmpty) expect(s.visible(s.activeChat!), isTrue);
      for (final space in s.spaces.where((sp) => sp.layout != null)) {
        expect(space.currentSlot, isNotNull);
      }
      for (final item in s.items.where((item) => item.slot != null)) {
        if (!s.listed(item.chat)) expect(s.name(item.chat), 'Choose a chat');
      }
      for (final draft in drafts.entries) {
        expect(s.conv(draft.key).draft, draft.value);
      }
    }
  });
}
