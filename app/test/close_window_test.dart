import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/app_log.dart';
import 'package:lalia/core/core.dart' show CoreFailure;
import 'package:lalia/ui/app.dart';
import 'package:lalia/ui/store.dart';

import 'support/player.dart';

class _Unsaved extends Staged {
  @override
  Future<void> close() async => throw const CoreFailure('Not saved: hello');
}

class _Broken extends Staged {
  @override
  Future<void> close() async => throw StateError('"exit" is broken');
}

/// The words that the window of Windows sends and waits for.
String _words(String name) => RegExp(
  '$name =\\s+R"\\((.*)\\)";',
).firstMatch(File('windows/runner/close_question.h').readAsStringSync())![1]!;

/// Closes the window of [core] as Windows does. Gives the answer, and what
/// Lalia asked of the window meanwhile.
Future<(String, List<String>)> _close(WidgetTester tester, Staged core) async {
  const window = MethodChannel('lalia/window');
  final asked = <String>[];
  final messenger = tester.binding.defaultBinaryMessenger;
  messenger.setMockMethodCallHandler(window, (call) async {
    asked.add(call.method);
    return null;
  });
  addTearDown(() => messenger.setMockMethodCallHandler(window, null));
  final store = Store(core, clientId: 'a');
  await tester.pumpWidget(LaliaApp(store: store));
  final answer = messenger.handlePlatformMessage(
    SystemChannels.platform.name,
    ByteData.sublistView(utf8.encode(_words('kCloseQuestion'))),
    null,
  );
  // Not until all is still: the sign that it closes keeps turning.
  await tester.pump();
  await tester.pump(const Duration(seconds: 1));
  return (utf8.decode(Uint8List.sublistView((await answer)!)), asked);
}

void main() {
  test('macOS asks with the words of Windows', () {
    final mac = File('macos/Runner/AppDelegate.swift').readAsStringSync();
    expect(mac, contains('#"${_words('kCloseQuestion')}"#'));
    expect(mac, contains('#"${_words('kCloseAnswer')}"#'));
  });

  testWidgets(
    'a close that saved everything lets the window go',
    (tester) async {
      final (answer, _) = await _close(tester, Staged());
      expect(answer, _words('kCloseAnswer'));
    },
    variant: TargetPlatformVariant.desktop(),
  );

  testWidgets(
    'a close that could not save brings the window back',
    (tester) async {
      final (answer, asked) = await _close(tester, _Unsaved());
      expect(answer, isNot(_words('kCloseAnswer')));
      expect(
        SystemChannels.platform.codec.decodeEnvelope(
          ByteData.sublistView(utf8.encode(answer)),
        ),
        {'response': 'cancel'},
      );
      expect(asked.last, 'show');
      expect(find.text('Not saved: hello'), findsOneWidget);
      expect(tester.takeException(), isA<CoreFailure>());
    },
    variant: TargetPlatformVariant.desktop(),
  );

  testWidgets('a fault in the close is no yes', (tester) async {
    // The log that a person can send says its kind and place, not its words.
    final dir = Directory.systemTemp.createTempSync('lalia-close-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final before = (FlutterError.onError, PlatformDispatcher.instance.onError);
    final appLog = AppLog('${dir.path}/log.txt');
    addTearDown(appLog.close);
    final (answer, asked) = await _close(tester, _Broken());
    FlutterError.onError = before.$1;
    PlatformDispatcher.instance.onError = before.$2;
    expect(tester.takeException(), isStateError);
    final log = File(appLog.path).readAsStringSync();
    expect('error '.allMatches(log), hasLength(1));
    expect(log, contains(' error StateError '));
    expect(log, contains('close_window_test.dart'));
    expect(log, isNot(contains('is broken')));
    expect(answer, isNot(_words('kCloseAnswer')));
    expect(asked.last, 'show');
    // The window says so. It does not look as if it were still saving.
    await tester.pumpAndSettle();
    expect(find.textContaining('Could not close chat cleanly'), findsOneWidget);
    expect(find.text('Saving before closing…'), findsNothing);
  }, variant: TargetPlatformVariant.desktop());
}
