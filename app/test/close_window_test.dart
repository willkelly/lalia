import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart' show CoreFailure;
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

import 'support/player.dart';

class _Unsaved extends Staged {
  @override
  Future<void> close() async => throw const CoreFailure('Not saved: hello');
}

void main() {
  testWidgets(
    'a close that could not save brings the window back',
    (tester) async {
      const window = MethodChannel('lalia/window');
      final asked = <String>[];
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(window, (call) async {
        asked.add(call.method);
        return null;
      });
      addTearDown(() => messenger.setMockMethodCallHandler(window, null));
      final store = Store(_Unsaved(), clientId: 'a');
      await tester.pumpWidget(LaliaApp(store: store));
      const channel = SystemChannels.platform;
      final answer = messenger.handlePlatformMessage(
        channel.name,
        channel.codec.encodeMethodCall(
          const MethodCall('System.requestAppExit'),
        ),
        null,
      );
      await tester.pumpAndSettle();
      expect(channel.codec.decodeEnvelope((await answer)!), {
        'response': 'cancel',
      });
      expect(asked.last, 'show');
      expect(find.text('Not saved: hello'), findsOneWidget);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );
}
