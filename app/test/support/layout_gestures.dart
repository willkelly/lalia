import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show Snapshot, generalChannel;
import 'package:lalia/ui/appearance_file.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'app.dart';
import 'player.dart' show Staged;
import 'screen_world.dart';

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
    if (w.store.state.dialog case AppearanceDialog d) {
      w.store.dispatch(PreviewLayout(d, layout));
    }
    await tester.pumpAndSettle();
    expect(find.text('Use'), findsOneWidget);
  }

  Future<void> use(SharedLayout layout) async {
    await preview(layout);
    await click(tester, find.text('Use'));
  }

  world.note('write, open beside and stack');
  await w.type(drafts[general] = 'mine in General');
  await w.open(other, beside: true);
  await check(general);
  world.compare();
  await alt(tester, LogicalKeyboardKey.bracketLeft);
  await check(general);
  expect(w.store.state.activeSpace.column!.items, hasLength(2));
  world.note('replace the stack, then undo with a newer draft');
  await preview(file);
  final people = tester.getRect(find.byKey(const ValueKey('sample-people')));
  await click(tester, find.text('Cancel'));
  await check(general);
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
  await _settings(tester);
  tester.view.physicalSize = const Size(320, 640);
  await check(general);
  await preview(file);
  await tester.sendKeyEvent(LogicalKeyboardKey.escape);
  await check(general);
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
  await world.restart(w, dies: true);
  await check(general);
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
