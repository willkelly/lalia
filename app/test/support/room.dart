import 'dart:ui' show Tristate;

import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/ident.dart';
import 'package:lalia/ui/store.dart';
import 'package:lalia/ui/watch.dart';

import 'app.dart';

/// The semantics identifier the keyboard is at: that of the nearest
/// identified widget around what has focus, or null.
String? focusedId() {
  final context = FocusManager.instance.primaryFocus?.context;
  if (context == null) return null;
  String? found;
  context.visitAncestorElements((element) {
    final widget = element.widget;
    if (widget is Semantics && widget.properties.identifier != null) {
      found = widget.properties.identifier;
      return false;
    }
    return true;
  });
  return found;
}

/// Presses [key] as a person does: it is still down when the frame in
/// which the keyboard moves is drawn.  The window tells a move by a key
/// from one by a click by the key that is held (`_onFocus` in
/// `lib/ui/app.dart`), and gives the keyboard back to the composer
/// after a click.
Future<void> pressKey(WidgetTester tester, LogicalKeyboardKey key) async {
  await tester.sendKeyDownEvent(key);
  await tester.pump();
  await tester.sendKeyUpEvent(key);
}

/// Presses Tab until the keyboard is at what carries [identifier], and
/// returns everything it passed on the way.  Fails if a whole round of
/// the window does not come to it.
Future<List<String>> tabTo(WidgetTester tester, String identifier) async {
  final passed = <String>[];
  for (var i = 0; i < 200; i++) {
    await pressKey(tester, LogicalKeyboardKey.tab);
    final at = focusedId();
    if (at == identifier) return passed;
    if (at != null) passed.add(at);
  }
  fail('Tab never reaches $identifier; it passes ${passed.toSet()}');
}

/// Everything at or under what carries [identifier] that can be tapped
/// can also take the keyboard's focus.
void checkReach(WidgetTester tester, String identifier, String why) {
  void visit(SemanticsNode node) {
    final data = node.getSemanticsData();
    if (data.hasAction(SemanticsAction.tap)) {
      expect(
        data.flagsCollection.isFocused,
        isNot(Tristate.none),
        reason: '${data.identifier} "${data.label}" cannot take focus: $why',
      );
    }
    node.visitChildren((child) {
      visit(child);
      return true;
    });
  }

  visit(tester.getSemantics(byId(identifier)));
}

/// What the widgets show of the watch room must be what [watchView]
/// says: the panel exactly while it is open, one room at most, the chip
/// exactly while there is a room to return to, the invitation only in
/// its own conversation, and no button but the view's.
void checkRoom(WidgetTester tester, Store store, String why) {
  final s = store.state;
  final covered = s.dialog != null || s.drawerOpen;
  final watch = store.watch;
  final view = watchView(watch, nowMs: store.now());
  final ids = exposedIds(tester);
  int count(String id) => ids.where((x) => x == id).length;
  final shown = !covered && watch.open;
  expect(count('watch'), shown ? 1 : 0, reason: 'panel: $why');
  expect(
    count('watch-chip'),
    !covered && !watch.open && view.chip != null ? 1 : 0,
    reason: 'chip: $why',
  );
  final chat = watch.room?.chat;
  expect(
    [
      for (final id in ids)
        if (id.startsWith('watch-invite:')) id,
    ],
    [
      if (!covered &&
          !watch.open &&
          view.invite != null &&
          chat != null &&
          s.visible(chat))
        'watch-invite:${chat.replaceAll('%', '%25').replaceAll(':', '%3A')}',
    ],
    reason: 'invitation: $why',
  );
  final offered = {
    for (final id in ids)
      if (id.startsWith('watch-action:')) id.substring('watch-action:'.length),
  };
  if (shown) {
    expect(offered, {
      'close',
      for (final b in view.buttons) b.op,
    }, reason: 'buttons: $why');
    checkReach(tester, 'watch', why);
  } else {
    expect(
      {for (final b in view.invite?.buttons ?? const <RoomButton>[]) b.op},
      containsAll(offered),
      reason: 'buttons: $why',
    );
  }
  // The room never takes the active conversation or note's place.
  final active = s.activeChat;
  if (!covered && active != null) {
    final note = s.notes[active];
    final id = note == null
        ? ident('compose', active)
        : ident('note-status', note.chat, note.id);
    expect(byId(id), findsOneWidget, reason: why);
  }
}
