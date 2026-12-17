// The built desktop app with the core executable bundled beside it.
// Run with tool/linux-test from the repository's development shell.

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/main.dart';
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

import '../test/support/app.dart';
import '../test/support/until.dart';

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('a message typed in the window reaches the bundled core', (
    tester,
  ) async {
    final core = await openCore();
    final store = Store(core, clientId: newClientId());
    await tester.pumpWidget(LaliaApp(store: store));
    await until(store, (s) => s.activeChat != null);
    await tester.pumpAndSettle();
    expect(store.state.coreStopped, isNull);
    expect(store.state.core.simulated, isTrue);
    final chat = store.state.activeChat!;

    await tester.enterText(composer(chat), 'hello from the window');
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await until(store, (s) => s.rowsOf(chat).isNotEmpty);
    await tester.pumpAndSettle();
    expect(find.text('hello from the window'), findsOneWidget);
    expect(find.text('Queued on this device'), findsOneWidget);

    await tester.tap(byId('sim:online'));
    await until(store, (s) => s.rowsOf(chat).single.status == 'sending');
    await tester.pumpAndSettle();
    await tester.ensureVisible(byId('sim:confirm'));
    await tester.tap(byId('sim:confirm'));
    await until(store, (s) => s.rowsOf(chat).single.status == 'sent');
    await tester.pumpAndSettle();
    expect(find.text('Sent to a peer'), findsOneWidget);

    await core.close();
    await until(store, (s) => s.coreStopped != null);
    store.dispose();
  });
}
