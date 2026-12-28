import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/app_menu.dart';
import 'package:lalia/ui/app_menu_setting.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  const channel = MethodChannel('lalia/app_menu');
  final messenger =
      TestDefaultBinaryMessengerBinding.instance.defaultBinaryMessenger;
  tearDown(() => messenger.setMockMethodCallHandler(channel, null));

  testWidgets(
    'the app menu switch reflects only a completed change',
    (tester) async {
      final changes = <bool>[];
      var answer = 'absent';
      messenger.setMockMethodCallHandler(channel, (call) async {
        if (call.arguments case final bool on) changes.add(on);
        return answer;
      });
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: AppMenuSetting(
              below: (absent) => Text(absent ? 'Missing' : 'No hint'),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final tile = find.byType(SwitchListTile);
      expect(tester.widget<SwitchListTile>(tile).value, isFalse);
      expect(find.text('Missing'), findsOneWidget);
      expect(changes, isEmpty);
      answer = 'installed';
      await tester.tap(tile);
      await tester.pumpAndSettle();
      expect(tester.widget<SwitchListTile>(tile).value, isTrue);
      expect(find.text('Missing'), findsNothing);
      answer = 'conflict';
      await tester.tap(tile);
      await tester.pumpAndSettle();
      expect(tile, findsNothing);
      expect(find.textContaining('left it alone'), findsOneWidget);
      answer = 'absent';
      await tester.tap(find.text('Check again'));
      await tester.pumpAndSettle();
      expect(tester.widget<SwitchListTile>(tile).value, isFalse);
      expect(changes, [true, false]);
    },
    variant: TargetPlatformVariant.only(TargetPlatform.linux),
  );

  test('only a change asks the runner to write the entry', () async {
    var installed = false;
    final changes = <bool>[];
    messenger.setMockMethodCallHandler(channel, (call) async {
      switch ((call.method, call.arguments)) {
        case ('status', null):
          break;
        case ('setEnabled', bool enabled):
          changes.add(enabled);
          installed = enabled;
        default:
          fail('Unexpected menu request: $call');
      }
      return installed ? 'installed' : 'absent';
    });
    expect(await AppMenu.status(), AppMenuState.absent);
    expect(await AppMenu.setEnabled(true), AppMenuState.installed);
    expect(await AppMenu.status(), AppMenuState.installed);
    expect(await AppMenu.setEnabled(false), AppMenuState.absent);
    expect(changes, [true, false]);
  });

  test('an unavailable runner, a conflict and a failure differ', () async {
    expect(await AppMenu.status(), AppMenuState.unavailable);
    messenger.setMockMethodCallHandler(channel, (_) async => 'conflict');
    expect(await AppMenu.setEnabled(false), AppMenuState.conflict);
    messenger.setMockMethodCallHandler(channel, (_) async => 'unknown');
    expect(await AppMenu.setEnabled(true), AppMenuState.failed);
    messenger.setMockMethodCallHandler(channel, (_) async {
      throw PlatformException(code: 'error');
    });
    expect(await AppMenu.status(), AppMenuState.failed);
  });
}
