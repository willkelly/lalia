import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:ui' show AppExitResponse;

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/app_log.dart';
import 'package:lalia/core/core.dart' show CoreFailure;
import 'package:lalia/core/frb/api/updates.dart';
import 'package:lalia/core/frb_core.dart' show Updating;
import 'package:lalia/core/open_io.dart' show restartForUpdate;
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

/// A version that is loaded, and what became of each click on "Restart now".
class _Ready extends Fake implements Updates {
  final asked = <String>[];
  var closing = false;

  /// Why an accepted close starts nothing.
  String? refused;

  @override
  Future<bool> restart() async {
    if (closing) return false;
    asked.add('restart');
    return closing = true;
  }

  @override
  Future<void> closed({required bool accepted}) async {
    if (closing) asked.add(accepted ? 'new version' : 'stay');
    closing = false;
    if (refused case final why?) throw why;
  }
}

class _Updatable extends Staged implements Updating {
  _Updatable(this.ready);
  final _Ready ready;
  var saves = true;

  @override
  late final updates = Future<Updates?>.value(ready);
  @override
  Updates? restarting;

  @override
  Future<void> close() async {
    if (!saves) throw const CoreFailure('Not saved: hello');
  }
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

  // The engine of Windows answers a call to exit at once, always with
  // "cancel", and asks Lalia after that. The other two ask first.
  for (final asksFirst in [true, false]) {
    testWidgets('a restart follows the answer of Lalia, asked '
        '${asksFirst ? 'before' : 'after'} the engine answers', (tester) async {
      final messenger = tester.binding.defaultBinaryMessenger;
      messenger.setMockMethodCallHandler(
        const MethodChannel('lalia/window'),
        (_) async => null,
      );
      final answers = <String>[];
      Future<void> ask() async {
        final answer = await messenger.handlePlatformMessage(
          SystemChannels.platform.name,
          ByteData.sublistView(utf8.encode(_words('kCloseQuestion'))),
          null,
        );
        final said = SystemChannels.platform.codec.decodeEnvelope(answer!);
        answers.add((said as Map)['response'] as String);
      }

      final ready = _Ready();
      final core = _Updatable(ready)..saves = false;
      await tester.pumpWidget(LaliaApp(store: Store(core, clientId: 'a')));

      Future<void> click() async {
        unawaited(
          restartForUpdate(
            core,
            askToClose: () async => asksFirst ? await ask() : unawaited(ask()),
          ),
        );
        await tester.pump();
        await tester.pump(const Duration(seconds: 1));
      }

      await click();
      expect(tester.takeException(), isA<CoreFailure>());
      expect(answers, ['cancel']);
      expect(ready.asked, ['restart', 'stay']);

      core.saves = true;
      await click();
      expect(answers, ['cancel', 'exit']);
      expect(ready.asked, ['restart', 'stay', 'restart', 'new version']);

      // No click is left for a later close.
      await ask();
      expect(ready.asked, hasLength(4));
    }, variant: TargetPlatformVariant.desktop());
  }

  testWidgets('a version that is refused at the end brings the window back, '
      'which says what to do', (tester) async {
    // As `closed` of backend/api/src/api/updates.rs puts it together.
    const why =
        'The release key was changed. This version is not started. '
        'Close this window and open Lalia again.';
    final ready = _Ready()
      ..closing = true
      ..refused = why;
    final core = _Updatable(ready)..restarting = ready;
    final (answer, asked) = await _close(tester, core);
    expect(answer, isNot(_words('kCloseAnswer')));
    expect(asked.last, 'show');
    expect(find.text(why).hitTestable(), findsOneWidget);
    expect(tester.takeException(), isA<CoreFailure>());

    // Closing it, as it says, leads out and starts nothing.
    final again = tester.binding.handleRequestAppExit();
    await tester.pump();
    expect(await again, AppExitResponse.exit);
    expect(ready.asked, ['new version']);
  }, variant: TargetPlatformVariant.desktop());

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
