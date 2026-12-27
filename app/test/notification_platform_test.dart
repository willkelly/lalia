import 'package:flutter/foundation.dart' show defaultTargetPlatform;
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/ui/dialogs.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';
import 'support/player.dart';

void main() {
  testWidgets(
    'only this desktop attaches a notification controller',
    (tester) async {
      const channel = MethodChannel('lalia/notify');
      final messenger = tester.binding.defaultBinaryMessenger;
      final sessions = <String>{};
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call case MethodCall(
          method: 'status',
          arguments: {'session': final String session},
        )) {
          sessions.add(session);
        }
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(channel, null));

      final core = Staged();
      final store = await pumpApp(tester, core: core);
      core.show(
        extra: {
          'alerts': {'rings': 0, 'chats': []},
        },
      );
      store.dispatch(const OpenSettings());
      await tester.pumpAndSettle();
      final dialog = tester.widget<DialogLayer>(find.byType(DialogLayer));
      final windows = defaultTargetPlatform == TargetPlatform.windows;
      final mac = defaultTargetPlatform == TargetPlatform.macOS;
      expect(dialog.notifications != null, windows);
      expect(dialog.alerts != null, mac);
      expect(sessions, hasLength(windows || mac ? 1 : 0));
    },
    variant: TargetPlatformVariant({
      TargetPlatform.linux,
      TargetPlatform.windows,
      TargetPlatform.macOS,
    }),
  );
}
