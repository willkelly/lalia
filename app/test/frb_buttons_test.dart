@TestOn('linux')
library;

import 'dart:io';
import 'dart:ui' show Tristate;

import 'package:flutter/material.dart';
import 'package:flutter/semantics.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart' show Command, generalChannel;
import 'package:lalia/ui/hint.dart' show Hint;
import 'package:lalia/ui/model.dart' show Escape, SelectChat;

import 'support/app.dart';
import 'support/profiles.dart';

void main() {
  LiveTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
    'no button asks the node for what it cannot do',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 800));
      final tmp = await Directory.systemTemp.createTemp('lalia_buttons_');
      addTearDown(() => tmp.delete(recursive: true));
      final core = await foundCore('${tmp.path}/alice', memberName: 'Alice');
      final refused = <String>{}, seen = <String>{}, pressed = <String>{};
      var path = '';
      final listening = core.snapshots.listen((s) {
        if (s.error case final e? when e.startsWith('not available yet')) {
          refused.add('$path: $e');
        }
      });
      final store = await pumpApp(
        tester,
        core: core,
        launch: (_) async => true,
      );
      core.send(
        Command.submit(chat: generalChannel.id, id: 'one', text: 'hello'),
        900,
      );
      await tester.pumpAndSettle();

      // What a person can press is what a screen reader can press.
      final semantics = tester.ensureSemantics();
      final icons = <String>{};
      Map<String, SemanticsNode> shown() {
        for (final e in find.byType(IconButton).hitTestable().evaluate()) {
          final hint = e.findAncestorWidgetOfExactType<Hint>();
          final button = find.byElementPredicate((it) => it == e);
          final data = tester.getSemantics(button).getSemanticsData();
          final where = '$path: ${hint?.words ?? e.widget}';
          expect(data.label.trim(), isNotEmpty, reason: where);
          expect(data.tooltip, isNot(data.label), reason: where);
          if (hint != null && (e.widget as IconButton).onPressed != null) {
            expect(data.label, hint.words, reason: where);
            expect(data.hasAction(SemanticsAction.tap), isTrue, reason: where);
            icons.add(data.label);
          }
        }
        return {
          for (final node
              in find.semantics.byAction(SemanticsAction.tap).evaluate())
            if (node.getSemanticsData() case final data
                when data.flagsCollection.isEnabled != Tristate.isFalse &&
                    !data.flagsCollection.isTextField)
              '${data.tooltip} ${data.label}'.trim().replaceAll('\n', ' '):
                  node,
        };
      }

      Future<void> home() async {
        tester
            .state<NavigatorState>(find.byType(Navigator).first)
            .popUntil((route) => route.isFirst);
        for (var i = 0; i < 4; i++) {
          store.dispatch(const Escape());
        }
        store.dispatch(SelectChat(generalChannel.id));
        await tester.tapAt(const Offset(700, 400));
        await tester.pumpAndSettle();
      }

      Future<bool> press(String name) async {
        final node = shown()[name];
        if (node == null) return false;
        tester.binding.performSemanticsAction(
          SemanticsActionEvent(
            type: SemanticsAction.tap,
            viewId: tester.view.viewId,
            nodeId: node.id,
          ),
        );
        await tester.pumpAndSettle();
        return true;
      }

      await home();
      for (final first in shown().keys.toList()) {
        path = first;
        await home();
        final before = shown().keys.toSet();
        if (!await press(first)) continue;
        seen.add(path);
        // Many dialogs share their buttons; one press of each is enough.
        for (final second
            in shown().keys.toSet().difference(before).difference(pressed)) {
          await home();
          path = first;
          if (!await press(first)) continue;
          path = '$first > $second';
          if (await press(second)) seen.add(path);
          pressed.add(second);
        }
      }
      await home();
      // The walk went through the message menu and the field, not only
      // through what it found first.
      expect(pressed, containsAll(['Edit message', 'Nothing']));
      expect(icons, contains('Close'));
      // These belong to the service of the old network.
      expect(seen.where((p) => p.contains('Manage devices')), isEmpty);
      expect(refused, isEmpty);
      await listening.cancel();
      semantics.dispose();
    },
    timeout: const Timeout(Duration(minutes: 4)),
  );
}
