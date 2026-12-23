// The built desktop app with the node library bundled in it.
// Run with tool/linux-test from the repository's development shell.

import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:lalia/main.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

import '../test/support/app.dart';
import '../test/support/profiles.dart';
import '../test/support/until.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a message typed in the window reaches the bundled node', (
    tester,
  ) async {
    final dir = await Directory.systemTemp.createTemp('lalia-window-');
    addTearDown(() => dir.delete(recursive: true));
    final core = await foundCore('${dir.path}/alice', memberName: 'alice');
    final store = Store(core, clientId: newClientId());
    await tester.pumpWidget(LaliaApp(store: store));
    await until(store, (s) => s.activeChat != null);
    await tester.pumpAndSettle();
    expect(store.state.coreStopped, isNull);
    final chat = store.state.activeChat!;

    await tester.enterText(composer(chat), 'hello from the window');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await until(store, (s) => s.rowsOf(chat).isNotEmpty);
    await tester.pumpAndSettle();
    expect(find.text('hello from the window'), findsOneWidget);

    await core.close();
    await until(store, (s) => s.coreStopped != null);
    store.dispose();
  });
}
