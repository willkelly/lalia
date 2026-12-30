import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart' show PostedFiles;
import 'package:lalia/core/protocol.dart'
    show
        Chat,
        FileUse,
        FileUseState,
        NamedFile,
        Row,
        Snapshot,
        generalChannel,
        localMember;
import 'package:lalia/ui/app.dart' show Shell;
import 'package:lalia/ui/appearance.dart' show TrialBar;
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/theme.dart' show Look;
import 'package:lalia/ui/theme_file.dart' show SharedTheme;

import 'app.dart';
import 'fonts.dart' show loadFontsForPictures, picture;
import 'player.dart' show Staged;
import 'screen_devices.dart';
import 'screen_world.dart';

const foldPeople = 'fold or show people';

class _Posted extends Staged implements PostedFiles {
  final reads = <(FileUse, Completer<Uint8List?>)>[];

  @override
  Future<Uint8List?> postedBytes(FileUse post) {
    final answer = Completer<Uint8List?>();
    reads.add((post, answer));
    return answer.future;
  }
}

Future<void> usePostedLayout(WidgetTester tester) =>
    _posted(tester, AppearanceKind.layout);

Future<void> usePostedTheme(WidgetTester tester) =>
    _posted(tester, AppearanceKind.theme);

/// Keep the answer in flight while the post or the window changes.
Future<void> _posted(WidgetTester tester, AppearanceKind kind) async {
  await tester.runAsync(loadFontsForPictures);
  final core = _Posted();
  final store = await pumpApp(tester, core: core);
  final source = utf8.encode('''{"by":"Mia","arrangement":"strip","columns":[
    {"items":[{"part":"current-chat"}]},{"items":[{"part":"people"}]}]}''');
  var rev = 0;
  const other = Chat(id: '#dev', name: 'Dev', kind: 'channel');
  Future<void> frame(
    FileUseState state, {
    Uint8List? bytes,
    bool gone = false,
    String name = 'example.lalia-layout',
  }) async {
    final file = NamedFile(
      hash: 'a' * 64,
      size: (bytes ?? source).length,
      name: name,
    );
    final mine = state == FileUseState.onlyHere;
    final chat = generalChannel.id;
    core.out.add(
      Snapshot(
        rev: ++rev,
        online: true,
        chats: const [generalChannel, other],
        localEndpoint: '1' * 64,
        networkId: '2' * 64,
        defaultChat: chat,
        rows: [
          if (!gone)
            Row(
              chat: chat,
              id: 'm',
              eventId: 'post',
              author: mine ? localMember : 'mira',
              text: '',
              status: mine ? 'sent' : 'received',
              files: [file],
            ),
        ],
        fileUses: [
          FileUse(chat: chat, item: 'post', part: 0, file: file, state: state),
        ],
      ),
    );
    await tester.pumpAndSettle();
  }

  Future<Completer<Uint8List?>> press(String label) async {
    final count = core.reads.length;
    await click(tester, find.text(label));
    expect(core.reads, hasLength(count + 1));
    final (post, answer) = core.reads.last;
    expect((post.chat, post.item, post.part), (generalChannel.id, 'post', 0));
    return answer;
  }

  Future<void> escape() async {
    await tester.sendKeyEvent(LogicalKeyboardKey.escape);
    await tester.pumpAndSettle();
  }

  try {
    await frame(FileUseState.here, name: 'example.lalia-theme.txt');
    expect(find.text('Preview'), findsNothing);
    expect(find.text('Use'), findsNothing);
    await frame(FileUseState.fetching);
    expect(find.text('Preview'), findsNothing);
    expect(find.text('Use'), findsNothing);
    if (kind == AppearanceKind.theme) {
      const name = 'spring.lalia-theme';
      final bytes = utf8.encode(
        '\uFEFF{"name":"Spring","by":"Mia","future":9e90,'
        '"colours":{"background":"#E4EFE9"}}\r\n',
      );
      await frame(FileUseState.unreadable, name: name, bytes: bytes);
      expect(find.text('Use'), findsNothing);
      await frame(FileUseState.here, name: name, bytes: bytes);
      expect(byHint('Download'), findsOneWidget);
      (await press('Preview')).complete(bytes);
      await tester.pumpAndSettle();
      expect(store.state.themeTrial!.file.bytes, bytes);
      expect(store.state.themePath, isNull);
      expect(find.textContaining('By (from file):'), findsOneWidget);
      expect(Look.of(tester.element(find.text('Keep'))), same(Look.standard));
      await frame(FileUseState.here, name: name, gone: true, bytes: bytes);
      expect(store.state.themeTrial!.file.bytes, bytes);
      expect(find.text('Save a copy'), findsOneWidget);
      await escape();
      expect(store.state.visibleTheme, isNull);
      expect(store.state.canUndoTheme, isFalse);
      for (final state in [FileUseState.onlyHere, FileUseState.here]) {
        await frame(state, name: name, bytes: bytes);
        (await press('Use')).complete(bytes);
        await tester.pumpAndSettle();
        expect(store.state.themeTrial, isNull);
        expect(store.state.visibleTheme!.file.bytes, bytes);
        expect(store.state.canUndoTheme, isTrue);
        expect(find.textContaining('Theme applied.'), findsOneWidget);
        if (state == FileUseState.onlyHere) {
          store.dispatch(const UndoTheme());
          expect(store.state.canUndoTheme, isFalse);
        } else {
          store.dispatch(const UseLaliaLook());
          expect(store.state.canUndoTheme, isTrue);
        }
        await tester.pump();
        expect(find.textContaining('Theme applied.'), findsNothing);
        expect(store.state.visibleTheme, isNull);
      }
      final amended = utf8.encode(
        '{"name":"Snow","colours":{"background":"#ffffff","panel":"#000000"}}',
      );
      await frame(FileUseState.here, name: name, bytes: amended);
      (await press('Use')).complete(amended);
      await tester.pumpAndSettle();
      expect(find.textContaining('Theme applied.'), findsNothing);
      expect(find.text('1 colour made clearer.'), findsOneWidget);
      expect(store.state.themeTrial!.file.bytes, amended);
      final lost = await press('Use');
      await frame(FileUseState.here, name: name, gone: true, bytes: amended);
      lost.complete(amended);
      await tester.pumpAndSettle();
      expect(find.text(appearanceUnavailable), findsOneWidget);
      await escape();
      expect(store.state.themeTrial!.file.bytes, amended);
      await click(tester, find.text('Go back'));
      await tester.pumpAndSettle();
      store.dispatch(const UndoTheme());
      expect(store.state.visibleTheme!.file.bytes, bytes);
      await frame(FileUseState.here, name: name, bytes: amended);
      final late = await press('Preview');
      await escape();
      late.complete(amended);
      await tester.pumpAndSettle();
      expect(store.state.appearanceTrial, isNull);
      expect(store.state.visibleTheme!.file.bytes, bytes);
      return;
    }
    await frame(FileUseState.onlyHere);
    Future<void> capture(String name) async {
      await tester.runAsync(() => picture(tester, name));
    }

    await capture('layout-before');
    (await press('Preview')).complete(source);
    await tester.pumpAndSettle();
    final body = tester.getTopLeft(find.byType(TrialBar)).dy;
    final size = tester.view.physicalSize;
    await capture('layout-preview');
    await click(tester, find.text('Go back'));
    await tester.pumpAndSettle();
    await capture('layout-back');
    expect(store.state.activeSpace.layout, isNull);
    for (final state in [FileUseState.onlyHere, FileUseState.here]) {
      await frame(state);
      expect(byHint('Download'), findsOneWidget);
      expect(find.text('Preview'), findsOneWidget);
      final answer = await press('Use');
      answer.complete(source);
      await tester.pumpAndSettle();
      expect(store.state.dialog, isNull);
      expect(byId('layout-people'), findsOneWidget);
      expect(find.textContaining('Undo in Settings'), findsOneWidget);
      // Match the space left for the window above the trial bar.
      if (state == FileUseState.onlyHere) {
        ScaffoldMessenger.of(
          tester.element(byId('layout-people')),
        ).removeCurrentSnackBar();
        tester.view.physicalSize = Size(size.width, body);
        await tester.pumpAndSettle();
        await capture('layout-use');
        tester.view.physicalSize = size;
      }
      await tester.pumpAndSettle();
      await chord(tester, LogicalKeyboardKey.keyL, control: true, shift: true);
      await tester.pumpAndSettle();
      expect(store.state.activeSpace.layout, isNull);
      expect(store.state.canUndoLayout, isFalse);
      expect(byId('settings').hitTestable(), findsOneWidget);
      expect(find.textContaining('Undo in Settings'), findsNothing);
    }
    final lost = await press('Use');
    await frame(FileUseState.here, gone: true);
    lost.complete(source);
    await tester.pumpAndSettle();
    expect(find.text(appearanceUnavailable), findsOneWidget);
    expect(store.state.activeSpace.layout, isNull);
    await escape();
    await frame(FileUseState.here);
    final late = await press('Use');
    store.dispatch(const SelectChat('#dev'));
    late.complete(source);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#dev');
    expect(store.state.dialog, isNull);
    expect(store.state.activeSpace.layout, isNull);
    store.dispatch(const SelectChat('#general'));
    await tester.pumpAndSettle();
    final cancelled = await press('Preview');
    await escape();
    cancelled.complete(source);
    await tester.pumpAndSettle();
    expect(store.state.trial, isNull);
    expect(store.state.activeSpace.layout, isNull);
    await frame(FileUseState.here, bytes: Uint8List(AppearanceFile.limit + 1));
    final count = core.reads.length;
    await click(tester, find.text('Use'));
    await tester.pumpAndSettle();
    expect(core.reads, hasLength(count));
    expect(find.text('This file is larger than 64 KB.'), findsOneWidget);
    await escape();
    for (final (item, reason) in [
      ('"slot":2', 'A place for the current chat was added.'),
      (
        '"part":"current-chat","collapsed":true',
        'The current chat was unfolded.',
      ),
      ('"part":"voice"', 'This layout needs a newer Lalia.'),
      ('"part":"notes"', 'This layout needs a newer Lalia.'),
    ]) {
      final bytes = utf8.encode('''{"by":"Mia","arrangement":"strip",
        "columns":[{"items":[{$item}]}]}''');
      await frame(FileUseState.here, bytes: bytes);
      (await press('Use')).complete(bytes);
      await tester.pumpAndSettle();
      expect(find.text(reason), findsOneWidget);
      if (reason.contains('newer')) {
        expect(store.state.trial, isNull);
      } else {
        expect(find.textContaining('By (from file):'), findsOneWidget);
        final notice = tester
            .getSemantics(find.text(reason))
            .getSemanticsData();
        expect(notice.flagsCollection.isLiveRegion, isTrue);
        expect(notice.label, contains('By (from file):'));
        expect(notice.label, contains(reason));
        expect(store.state.activeSpace.layout, same(store.state.trial!.layout));
        expect(find.text('Keep'), findsOneWidget);
        if (item.contains('collapsed')) {
          tester.view.physicalSize = const Size(320, 640);
          tester.platformDispatcher.textScaleFactorTestValue = 2;
          try {
            await tester.pumpAndSettle();
            await capture('layout-correction');
            for (final label in ['Keep', 'Go back', 'Save a copy']) {
              final button = find.text(label);
              await tester.ensureVisible(button);
              await tester.pumpAndSettle();
              expect(button.hitTestable(), findsOneWidget);
            }
          } finally {
            tester.view.physicalSize = size;
            tester.platformDispatcher.clearTextScaleFactorTestValue();
          }
        }
      }
      await escape();
      expect(store.state.activeSpace.layout, isNull);
    }
    final broken = utf8.encode('{\n?');
    await frame(FileUseState.here, bytes: broken);
    (await press('Use')).complete(broken);
    await tester.pumpAndSettle();
    expect(find.text('Invalid JSON on line 2.'), findsOneWidget);
    expect(store.state.activeSpace.layout, isNull);
  } finally {
    await tester.pumpWidget(const SizedBox());
    await settleKeyboard(tester);
  }
}

class ThemeGestures extends ScreenFeature {
  Look? _previous;

  @override
  List<String>? words(Device d, Row row) => null;

  @override
  Future<void> opened(World w) async => _previous = null;

  @override
  void restarted(Device d) {
    if (d is Windowed) _previous = null;
  }

  @override
  List<Gesture<Object?>> get gestures => [
    for (final dialog in [false, true])
      for (final undo in [false, true])
        Gesture<AppearanceEvent>(
          undo ? 'undo theme' : 'use theme',
          inDialog: dialog,
          menu: AtMenu.also,
          leadsTo: undo ? const {} : const {'undo theme'},
          when: (w, d) =>
              d.store.state.trial == null &&
              (undo
                  ? _previous != null
                  : d.store.state.dialog == null ||
                        d.store.state.visibleTheme != null),
          window: (d, event) async {
            d.store.dispatch(event);
            await d.world.quiet();
          },
          deed: (w, d, press) async {
            final store = d.store;
            final before = store.state;
            final film = store.film;
            final focus = FocusManager.instance.primaryFocus;
            Look shown() => Look.of(w.tester.element(find.byType(Shell)));
            final look = shown();
            final Look expected;
            if (undo) {
              w.note('${d.name}: undo theme');
              expected = _previous!;
              _previous = null;
              await press(const UndoTheme());
            } else {
              _previous = look;
              if (before.dialog != null) {
                w.note('${d.name}: use Lalia’s look with a dialog open');
                expected = Look.standard;
                await press(const UseLaliaLook());
              } else {
                final colour = look.brightness == Brightness.dark
                    ? '#ffffff'
                    : '#000000';
                w.note('${d.name}: use theme $colour');
                final theme = SharedTheme.read(
                  AppearanceFile.read(
                    'history.lalia-theme',
                    utf8.encode('{"colours":{"background":"$colour"}}'),
                  ),
                );
                expected = theme.look;
                await press(UseTheme(theme, tryFirst: false));
              }
            }
            expect(shown(), same(expected));
            expect(store.state.canUndoTheme, !undo);
            expect(
              store.state.activeSpace.toJson(),
              before.activeSpace.toJson(),
            );
            expect(store.state.dialog, same(before.dialog));
            expect(FocusManager.instance.primaryFocus, same(focus));
            expect(store.film, same(film));
            expect(store.state.voice?.mine?.join, before.voice?.mine?.join);
            SideGestures._drafts(d);
          },
        ),
  ];
}

class SideGestures extends ScreenFeature {
  UiState? _before;
  Object? _panes;
  bool _started = false;
  bool _restarted = false;

  @override
  Future<void> opened(World w) async {
    // A failed history can stop mid-try before a smaller one starts.
    _before = null;
    _started = _restarted = false;
  }

  @override
  List<String>? words(Device d, Row row) => null;

  // Both test widths still fit the same number of chats. The model for
  // the other gestures can therefore check every visible line as usual.
  static SharedLayout _sides({bool folded = false}) => SharedLayout.read(
    AppearanceFile.read(
      'sides.lalia-layout',
      utf8.encode('''{"arrangement":"strip","columns":[
        {"width":"half","items":[{"part":"chat-list"}]},
        {"items":[{"part":"current-chat"}]},
        {"width":"half","items":[{"part":"people","collapsed":$folded}]}
      ]}'''),
    ),
  );

  static Future<void> use(World w) async {
    final store = w.window.store;
    store.dispatch(UseLayout(LayoutPreview(store.state, _sides())));
    await w.quiet();
    expect(byId('fold-people'), findsOneWidget);
  }

  static void _saved(UiState actual, UiState expected) {
    final a = SavedWindow.capture(actual), b = SavedWindow.capture(expected);
    expect(a?.json, b?.json);
    expect(a?.folds, b?.folds);
  }

  static void _drafts(Device d) {
    for (final chat in d.chats) {
      expect(
        d.store.state.conv(chat).draft,
        d.held.drafts[chat] ?? '',
        reason: chat,
      );
    }
  }

  void _trying(Device d) {
    final s = d.store.state;
    expect(s.trial, isNotNull);
    _saved(s, _before!);
    expect(s.checkpointPanes(d.store.paneAnchors)?.toJson(), _panes);
    _drafts(d);
  }

  @override
  void restarted(Device d) {
    if (d is! Windowed || _before == null) return;
    _restarted = true;
    d.held.chat = _before!.activeChat!;
  }

  // Leave the try open across the next ordinary draw on either device.
  @override
  Future<void> rest(World w) async {
    if (_started) {
      _started = false;
    } else {
      await finish(w);
    }
  }

  Future<void> finish(World w) async {
    final before = _before;
    if (before == null) return;
    final d = w.window;
    if (!_restarted) {
      _trying(d);
      final screen = d.store.state.copy()..trial = null;
      final answer = w.pick([
        if (!d.covered && !d.held.busy && !d.held.filmAway) ...[
          'Keep',
          'Go back',
          if (!screen.takesEscape) 'Esc',
        ],
        'restart',
      ]);
      w.note('${d.name}: $answer while trying');
      if (answer == 'restart') {
        await w.restart(d, dies: true);
      } else {
        if (answer == 'Esc') {
          await w.tester.sendKeyEvent(LogicalKeyboardKey.escape);
        } else {
          await d.tap(find.text(answer));
        }
        if (answer == 'Keep') {
          await w.quiet();
          _saved(d.store.state, screen);
          expect(
            d.store.state.activeSpace.toJson(),
            screen.activeSpace.toJson(),
          );
          _drafts(d);
          w.note('${d.name}: Undo the kept layout');
          d.store.dispatch(const UndoLayout());
        }
        d.held.panes.clear();
        d.held.open(before.activeChat!);
        await w.quiet();
      }
    }
    final after = d.store.state;
    expect(after.trial, isNull);
    if (after.layoutChat(before.activeChat!)) {
      expect(after.activeChat, before.activeChat);
      expect(after.items.map((i) => i.chat), [before.activeChat]);
      _saved(after, before);
    }
    _drafts(d);
    _before = null;
    _restarted = false;
    w.compare();
  }

  @override
  List<Gesture<Object?>> get gestures => [
    Gesture<SharedLayout>(
      'try a layout',
      when: (w, d) =>
          _before == null &&
          d.store.state.items.length == 1 &&
          d.store.state.layoutChat(d.chat),
      window: (d, file) async {
        d.store.dispatch(
          UseLayout(
            LayoutPreview(d.store.state, file),
            anchors: d.store.paneAnchors,
            tryFirst: true,
          ),
        );
        await d.world.quiet();
      },
      deed: (w, d, press) async {
        final before = d.store.state;
        _before = before;
        _panes = before.checkpointPanes(d.store.paneAnchors)?.toJson();
        _started = true;
        for (final folded in [
          true,
          if (w.pick([true, false])) false,
        ]) {
          w.note('${d.name}: try a layout, People folded: $folded');
          await press(_sides(folded: folded));
          _trying(d);
          expect(byId(folded ? 'show-people' : 'fold-people'), findsOneWidget);
        }
      },
    ),
    Gesture<String>(
      foldPeople,
      when: (w, d) =>
          d.store.state.activeSpace.layout != null ||
          d.held.panes.length == 1 && d.store.state.layoutChat(d.chat),
      window: (d, id) => d.tap(byId(id)),
      deed: (w, d, press) async {
        final store = d.store;
        final trial = store.state.activeSpace.layout == null;
        w.note('${d.name}: ${trial ? 'try a layout and ' : ''}$foldPeople');
        if (trial) await use(w);
        final before = store.state;
        final film = store.film;
        final box = d.box();
        final side = byId('layout-people');
        final open = side.evaluate().isNotEmpty;
        await press(open ? 'fold-people' : 'show-people');
        await w.quiet();
        expect(side, open ? findsNothing : findsOneWidget);
        expect(byId('show-people'), open ? findsOneWidget : findsNothing);
        expect(store.state.activeChat, before.activeChat);
        expect(d.box(), box);
        expect(store.film, same(film));
        expect(store.state.voice?.mine?.join, before.voice?.mine?.join);
        // Other histories also exercise ordinary pane replacement, where a
        // new chat takes the active pane rather than a layout's fixed slot.
        if (trial) {
          await press('show-people');
          await w.quiet();
          expect(side, findsOneWidget);
          store.dispatch(const UndoLayout());
          await w.quiet();
          expect(store.state.activeSpace.layout, isNull);
        }
      },
    ),
  ];
}

SharedLayout _layout({bool list = true}) => SharedLayout.read(
  AppearanceFile.read(
    'people.lalia-layout',
    utf8.encode('''{
    "arrangement":"strip","columns":[
      {"items":[{"part":"current-chat"}]},
      {"items":[{"slot":7}]},
      {"width":"half","items":[{"part":"people"}]}
      ${list ? ',{"width":"wide","items":[{"part":"chat-list"}]}' : ''}
    ]}'''),
  ),
);

void _check(Store store, String active, Map<String, String> drafts) {
  final s = store.state;
  expect(s.items.map((i) => i.chat).toSet(), hasLength(s.items.length));
  expect(s.activeChat, active);
  expect(s.visible(active), isTrue);
  expect(s.known(active), isTrue);
  for (final MapEntry(:key, :value) in drafts.entries) {
    expect(s.conv(key).draft, value, reason: key);
  }
  if (byId('sidebar').evaluate().isEmpty) {
    expect(byHint('Conversations'), findsWidgets);
  } else {
    expect(byId('settings'), findsOneWidget);
  }
}

Future<void> _settings(WidgetTester tester) async {
  await click(tester, byHint('Conversations').first);
  await tester.pumpAndSettle();
  expect(byId('sidebar'), findsOneWidget);
  await click(tester, byId('settings'));
  await tester.pumpAndSettle();
  expect(byId('dialog'), findsOneWidget);
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await tester.pumpAndSettle();
  expect(byId('dialog'), findsNothing);
}

/// The same two live devices, draft store and restart as the mixed histories.
Future<void> arrangeWindow(World world) async {
  final w = world.window, tester = world.tester;
  final general = generalChannel.id;
  final other = world.chats.singleWhere((c) => c != general);
  final drafts = w.held.drafts;
  Future<void> check(String active) async {
    await world.quiet();
    _check(w.store, active, drafts);
  }

  final file = _layout();
  Future<void> appearance() async {
    if (byId('sidebar').evaluate().isEmpty) {
      await click(tester, byHint('Conversations').first);
      await tester.pumpAndSettle();
    }
    await click(tester, byId('settings'));
    await tester.pumpAndSettle();
    await tester.ensureVisible(find.text('Appearance'));
    await tester.pumpAndSettle();
    await click(tester, find.text('Appearance'));
    await tester.pumpAndSettle();
    expect(w.store.state.dialog, isA<AppearanceDialog>());
    expect(find.text('Changes apply this session only.'), findsNothing);
  }

  Future<void> preview(SharedLayout layout) async {
    await appearance();
    w.store.dispatch(
      UseLayout(
        LayoutPreview(w.store.state, layout),
        anchors: w.store.paneAnchors,
        tryFirst: true,
      ),
    );
    await tester.pumpAndSettle();
    expect(w.store.state.dialog, isNull);
    expect(w.store.state.activeSpace.layout, same(layout));
    expect(find.text('Keep'), findsOneWidget);
  }

  Future<void> use(SharedLayout layout) async {
    await preview(layout);
    await click(tester, find.text('Keep'));
  }

  world.note('post a layout, try it, keep it and undo');
  const name = 'people.lalia-layout';
  final path = File('${world.root.path}/$name');
  final bytes = utf8.encode('''{"arrangement":"strip","columns":[
    {"items":[{"part":"current-chat"}]},{"items":[{"part":"people"}]}]}''');
  await tester.runAsync(() => path.writeAsBytes(bytes));
  w.store.dispatch(AttachFile(general, paths: [path.path]));
  await world.until(
    () => w.store.state.waitingFiles(general).isEmpty ? 'the layout' : null,
  );
  final text = world.newText();
  await w.type(text);
  await w.send();
  w.held.sent(general);
  final line = world.did(w, (text: text, to: null));
  world.fileNames[line] = name;
  await world.quiet();
  expect(w.row(line).files.single.name, name);
  // The signed post and the file table can reach the window separately.
  await world.until(() {
    final use = w.store.state.fileUse(w.row(line), 0);
    return use == null ? 'the posted layout file' : null;
  });
  await world.quiet();
  expect(w.store.state.fileUse(w.row(line), 0)!.state.isHere, isTrue);
  expect(find.text('Preview').hitTestable(), findsOneWidget);
  await tester.runAsync(() => path.delete());
  await w.tap(find.text('Preview'));
  await check(general);
  expect(w.store.state.trial!.layout.file.bytes, bytes);
  await w.tap(find.text('Keep'));
  await check(general);
  final kept = SavedWindow.capture(w.store.state)!.json;
  await chord(tester, LogicalKeyboardKey.keyL, control: true, shift: true);
  await check(general);
  expect(SavedWindow.capture(w.store.state), isNull);
  await w.tap(find.text('Use'));
  await check(general);
  expect(w.store.state.trial, isNull);
  expect(SavedWindow.capture(w.store.state)!.json, kept);
  await chord(tester, LogicalKeyboardKey.keyL, control: true, shift: true);
  await check(general);
  world.compare();
  world.note('write, open beside and stack');
  await w.type(drafts[general] = 'mine in General');
  await w.open(other, beside: true);
  await check(general);
  world.compare();
  await alt(tester, LogicalKeyboardKey.bracketLeft);
  await check(general);
  expect(w.store.state.activeSpace.column!.items, hasLength(2));
  world.note('replace the stack, then undo with a newer draft');
  final stack = w.store.state.activeSpace.toJson();
  await preview(file);
  final people = tester.getRect(byId('layout-people'));
  await w.tap(byId('fold-people'));
  await check(general);
  await preview(_layout(list: false));
  await click(tester, find.text('Go back'));
  await check(general);
  expect(w.store.state.activeSpace.toJson(), stack);
  expect(SavedWindow.capture(w.store.state), isNull);
  expect(w.store.state.activeSpace.column!.items, hasLength(2));
  expect(w.store.state.canUndoLayout, isFalse);
  await use(file);
  await check(general);
  expect(tester.getTopLeft(byId('layout-people')).dx, people.left);
  expect(tester.getSize(byId('layout-people')).width, 216);
  expect(tester.getSize(byId('sidebar')).width, 300);
  expect(
    tester.getTopRight(byId('layout-people')).dx,
    lessThan(tester.getTopLeft(byId('sidebar')).dx),
  );
  await w.type(drafts[general] = 'changed in General');
  await tester.sendKeyDownEvent(LogicalKeyboardKey.controlLeft);
  await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyEvent(LogicalKeyboardKey.keyL);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
  await tester.sendKeyUpEvent(LogicalKeyboardKey.controlLeft);
  await check(general);
  expect(w.store.state.activeSpace.column!.items, hasLength(2));
  world.compare();
  world.note('choose the second chat and move it into another space');
  await use(file);
  await check(general);
  await alt(tester, LogicalKeyboardKey.arrowRight);
  await world.quiet();
  final empty = w.store.state.activeChat!;
  expect(w.store.state.name(empty), 'Choose a chat');
  await w.tap(find.byKey(ValueKey(('fill', empty, other))));
  w.held.open(other);
  await check(other);
  await w.type(drafts[other] = 'different draft');
  await alt(tester, LogicalKeyboardKey.pageDown, shift: true);
  await check(other);
  expect(w.store.state.space, 1);
  expect(w.store.state.activeItem!.slot, isNull);
  await alt(tester, LogicalKeyboardKey.pageUp);
  w.held.open(general);
  await check(general);
  world.note('no fixed chat list, shrink, reach Settings, restart');
  await use(_layout(list: false));
  await check(general);
  world.note('fold People, then try the same button under a dialog');
  await w.tap(byId('fold-people'));
  await check(general);
  final layout = w.store.state.activeSpace.layout!;
  expect(layout.folded('people'), isTrue);
  final show = byId('show-people').hitTestable();
  expect(show, findsOneWidget);
  await appearance();
  expect(show, findsNothing);
  w.store.dispatch(ToggleSide(layout, 'people'));
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await check(general);
  expect(show, findsOneWidget);
  tester.platformDispatcher.textScaleFactorTestValue = 2;
  try {
    await check(general);
    expect(tester.getSize(byId('show-people')).width, 60);
    await w.tap(byId('show-people'));
    await check(general);
    await w.tap(byId('fold-people'));
    await check(general);
  } finally {
    tester.platformDispatcher.clearTextScaleFactorTestValue();
  }
  await check(general);
  await _settings(tester);
  tester.view.physicalSize = const Size(320, 640);
  await check(general);
  expect(byId('show-people'), findsNothing);
  final folded = w.store.state.activeSpace.layout!;
  await preview(file);
  tester.platformDispatcher.textScaleFactorTestValue = 2;
  try {
    await tester.pumpAndSettle();
    for (final label in ['Keep', 'Go back', 'Save a copy']) {
      final button = find.text(label);
      await tester.ensureVisible(button);
      await tester.pumpAndSettle();
      expect(button.hitTestable(), findsOneWidget);
    }
  } finally {
    tester.platformDispatcher.clearTextScaleFactorTestValue();
  }
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await check(general);
  expect(w.store.state.trial, isNull);
  expect(w.store.state.activeSpace.layout, same(folded));
  expect(folded.folded('people'), isTrue);
  expect(w.store.state.canUndoLayout, isTrue);
  expect(w.store.state.visibleItems, hasLength(1));
  await alt(tester, LogicalKeyboardKey.arrowRight);
  await world.quiet();
  expect(w.store.state.name(w.store.state.activeChat!), 'Choose a chat');
  await _settings(tester);
  await alt(tester, LogicalKeyboardKey.arrowLeft);
  await check(general);
  tester.view.physicalSize = w.size;
  await check(general);
  final before = SavedWindow.capture(w.store.state)!.json;
  await preview(file);
  await w.tap(byId('fold-people'));
  await check(general);
  expect(SavedWindow.capture(w.store.state)?.json, before);
  await world.restart(w, dies: true);
  await check(general);
  expect(w.store.state.trial, isNull);
  expect(byId('show-people'), findsOneWidget);
  expect(SavedWindow.capture(w.store.state)?.json, before);
  expect(w.store.state.canUndoLayout, isFalse);
  expect(w.store.state.place(other)?.space, 1);
  world.note('reset, undo, reset');
  await appearance();
  await click(tester, find.text('Reset the layout'));
  await check(general);
  expect(byId('layout-people'), findsNothing);
  await appearance();
  await click(tester, find.text('Undo'));
  await check(general);
  expect(byId('show-people'), findsOneWidget);
  expect(SavedWindow.capture(w.store.state)?.json, before);
  w.store.dispatch(const ResetLayout());
  await check(general);
  expect(SavedWindow.capture(w.store.state), isNull);
}

/// A directory push can remove a chat while its slot has focus.
Future<void> loseLayoutChat(WidgetTester tester) async {
  try {
    await _loseLayoutChat(tester);
  } finally {
    await tester.pumpWidget(const SizedBox());
    await settleKeyboard(tester);
  }
}

Future<void> _loseLayoutChat(WidgetTester tester) async {
  final core = Staged();
  final store = await pumpApp(tester, core: core);
  core.show();
  await tester.pumpAndSettle();
  final file = _layout(list: false);
  store.dispatch(
    UseLayout(LayoutPreview(store.state, file, choices: {7: '#dev'})),
  );
  store.dispatch(const FocusItem('#dev'));
  await tester.pumpAndSettle();
  _check(store, '#dev', const {});
  final frame = store.state.core;
  core.out.add(
    Snapshot(
      rev: frame.rev + 1,
      online: frame.online,
      simulated: frame.simulated,
      chats: frame.chats.where((c) => c.id != '#dev').toList(),
      rows: const [],
    ),
  );
  await tester.pumpAndSettle();
  expect(store.state.isOpen('#dev'), isFalse);
  final empty = store.state.activeChat!;
  _check(store, empty, const {});
  expect(store.state.name(empty), 'Choose a chat');
  expect(find.byKey(ValueKey(('fill', empty, '#dev'))), findsNothing);
  await _settings(tester);
}
