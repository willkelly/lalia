import 'dart:ui' show Tristate;

import 'package:flutter/semantics.dart';
import 'package:flutter/services.dart';
import 'package:flutter/widgets.dart';
import 'package:flutter_test/flutter_test.dart';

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
