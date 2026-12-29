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
import 'package:lalia/core/core.dart' show LocalCore;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/appearance_io.dart';
import 'package:lalia/ui/channel_choices.dart';
import 'package:lalia/ui/desktop_files.dart' show desktopPaths;
import 'package:lalia/ui/message_file.dart' show fileSteps;
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart' show Store;

import 'support/app.dart' show click, pumpApp;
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

  void frame(int rev, {bool complete = true}) => out.add(
    Snapshot.fromJson({
      'rev': rev,
      'online': false,
      'network_id': network,
      'local_endpoint': local,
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
       {"items":[{"part":"current-chat"}]},{"items":[{"slot":7}]}]}''';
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
        final before = store.state.dialog;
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
          await tester.runAsync(() async {
            final changed = Completer<void>();
            void answer() {
              if (store.state.dialog != before && !changed.isCompleted) {
                changed.complete();
              }
            }

            store.addListener(answer);
            try {
              button.onPressed!();
              await changed.future;
            } finally {
              store.removeListener(answer);
            }
          });
        } finally {
          chooser(null);
        }
        await tester.pumpAndSettle();
        expect(requests, [file == original ? 'open' : 'save']);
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
      await click(tester, find.text('Chat 7'));
      await tester.pumpAndSettle();
      Finder option(String id) => find.byKey(ValueKey<(int, String?)>((7, id)));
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
      await choose('Save a copy', copy);
      expect(
        find.text('That name is taken. Choose another name.'),
        findsOneWidget,
      );
      expect(copy.readAsStringSync(), source);
      await click(tester, find.text('Use'));
      await tester.pumpAndSettle();
      expect(store.state.activeSpace.layout!.file.bytes, utf8.encode(source));
      expect(store.state.items.singleWhere((i) => i.slot == 7).chat, two);
      expect(store.state.isOpen(one), isFalse);
      expect(store.state.slotChoices(preview: false), {one: firstName});
      store.dispatch(const OpenSettings());
      store.dispatch(const OpenAppearance());
      await tester.pumpAndSettle();
      final export = File(_path(root, 'public'));
      await choose('Export my layout', export);
      expect(
        export.readAsBytesSync(),
        layout([
          current,
          {'slot': 1},
        ]).file.bytes,
      );
      await click(tester, find.text('Undo'));
      await tester.pumpAndSettle();
      expect(store.state.activeSpace.layout, isNull);
      expect(store.state.voice?.mine?.join, BigInt.from(7));
      expect(core.done, isEmpty);
    }),
  );

  test(
    'a post preview keeps the bytes opened once and closes on access loss',
    () => _onHost(() async {
      final root = Directory.systemTemp.createTempSync('layout-post-');
      addTearDown(() => root.deleteSync(recursive: true));
      final path = File(_path(root, 'window'));
      final bytes = layout([current, 'people']).file.bytes;
      path.writeAsBytesSync(bytes);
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
        savedPath: path.path,
      );
      final core = Staged();
      final store = Store(core, clientId: 'post');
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
      try {
        frame(1);
        store.dispatch(const SelectChat('#general'));
        Future<LayoutPreview> open() async {
          final ready = Completer<void>();
          void check() {
            if (store.state.dialog case AppearanceDialog(
              preview: null,
              notice: null,
            )) {
              return;
            }
            if (!ready.isCompleted) ready.complete();
          }

          store.addListener(check);
          try {
            fileSteps(
              store,
              use,
              null,
            ).singleWhere((s) => s.label == 'Preview layout').press!();
            await ready.future;
          } finally {
            store.removeListener(check);
          }
          if (store.state.dialog case AppearanceDialog(
            preview: final preview?,
          )) {
            return preview;
          }
          if (store.state.dialog case AppearanceDialog(notice: final notice?)) {
            fail(notice);
          }
          fail('Missing attachment preview');
        }

        final shown = await open();
        path.writeAsStringSync('changed');
        frame(2, saved: false);
        expect(shown.layout.file.bytes, bytes);
        store.dispatch(UseLayout(shown));
        expect(store.state.activeSpace.layout!.file.bytes, bytes);
        store.dispatch(const UndoLayout());
        path.writeAsBytesSync(bytes);
        frame(3);
        final again = await open();
        frame(4, denied: true);
        expect(store.state.dialog, isA<StatusDialog>());
        store.dispatch(const Escape());
        store.dispatch(UseLayout(again));
        expect(store.state.activeSpace.layout, isNull);
        expect(store.state.offersLayout(use), isFalse);
      } finally {
        await store.close();
        await core.close();
      }
    }),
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
    'a saved attachment is bound to its post, part, name, hash and path',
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
      expect(sim.s.offersLayout(use), isTrue);
      sim.fire(OpenAppearance(post: use));
      final open = sim.s.dialog;
      if (open is! AppearanceDialog) fail('Expected a layout preview');
      frame(saved(path: '/different'));
      sim.fire(PreviewLayout(open, layout([current])));
      expect(sim.s.dialog, isA<StatusDialog>());
      expect(sim.s.offersLayout(use), isFalse);
      frame(
        saved(
          file: const NamedFile(
            hash: 'dcba',
            size: 7,
            name: 'sample.lalia-layout',
          ),
        ),
      );
      expect(sim.s.offersLayout(use), isFalse);
      frame(use, post: false);
      expect(sim.s.offersLayout(use), isFalse);
    },
  );

  test(
    'a stale Use cannot confirm a refreshed preview or restore a lost label',
    () {
      final sim = Sim()
        ..fire(const OpenSettings())
        ..fire(const OpenAppearance());
      final dialog = sim.s.dialog;
      if (dialog is! AppearanceDialog) fail('Expected Appearance');
      sim.fire(
        PreviewLayout(dialog, layout([current, slot]), choices: {7: '#dev'}),
      );
      final shown = sim.s.dialog;
      if (shown is! AppearanceDialog) fail('Expected preview');
      withdraw(sim, '#dev');
      sim.fire(UseLayout(shown.preview!));
      expect(sim.s.activeSpace.layout, isNull);
      final refreshed = sim.s.dialog;
      if (refreshed is! AppearanceDialog) fail('Expected refreshed preview');
      expect(refreshed.preview!.chats[7], isNull);
      expect(refreshed.notice, contains('Use again'));
      sim.fire(UseLayout(refreshed.preview!));
      expect(sim.s.activeSpace.layout, isNotNull);
    },
  );

  test('a queued Use expires on cancel, even on reopening the same file', () {
    final sim = Sim()
      ..fire(const OpenSettings())
      ..fire(const OpenAppearance());
    final first = sim.s.dialog;
    if (first is! AppearanceDialog) fail('Expected Appearance');
    sim.fire(PreviewLayout(first, layout([current, slot])));
    final shown = sim.s.dialog;
    if (shown is! AppearanceDialog) fail('Expected a preview');
    final cancelled = shown.preview!;
    sim.fire(const Escape());
    sim.fire(UseLayout(cancelled));
    expect(sim.s.activeSpace.layout, isNull);
    expect(sim.s.canUndoLayout, isFalse);
    sim.fire(const OpenSettings());
    sim.fire(const OpenAppearance());
    if (sim.s.dialog case AppearanceDialog d) {
      sim.fire(PreviewLayout(d, cancelled.layout));
    }
    final reopened = sim.s.dialog;
    if (reopened is! AppearanceDialog) fail('Expected another preview');
    sim.fire(UseLayout(cancelled));
    expect(sim.s.activeSpace.layout, isNull);
    sim.fire(UseLayout(reopened.preview!));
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
      switch (tc.draw(integers(min: 0, max: 13))) {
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
            sim.fire(RestoreWindow(SavedWindow.read(saved.json)!));
          }
        case 13:
          sim.fire(ViewportChanged(fit: state.narrow ? 2 : 1, lines: 40));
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
