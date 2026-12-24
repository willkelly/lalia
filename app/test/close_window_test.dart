import 'dart:convert';
import 'dart:io';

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
    },
    variant: TargetPlatformVariant.desktop(),
  );

  testWidgets('a fault in the close is no yes', (tester) async {
    final (answer, asked) = await _close(tester, _Broken());
    expect(answer, isNot(_words('kCloseAnswer')));
    expect(asked.last, 'show');
  }, variant: TargetPlatformVariant.desktop());
}
