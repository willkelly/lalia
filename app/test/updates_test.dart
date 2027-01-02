import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/devices.dart';
import 'package:lalia/core/frb/api/updates.dart';
import 'package:lalia/core/service.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/devices.dart';
import 'package:lalia/ui/updates.dart';

class _Port implements DevicesPort {
  int reads = 0;
  @override
  Future<Asked> ask(NetworkAsk ask) async {
    expect(ask.act, isNull);
    reads++;
    return (request: Uint8List(1), refused: null);
  }

  @override
  Future<Map<String, Object?>> post(
    String what,
    Map<String, String> body,
  ) async {
    expect(what, 'read');
    return {'roster': 'AA=='};
  }

  @override
  void abort() {}

  @override
  Future<void> take(Uint8List roster) async {}
}

const _ownLine = 'ssh-ed25519 OWN';
const _ownShown = 'SHA256:abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ';
const _builtIn = ReleaseKeys(
  built: [
    'SHA256:1111111111111111111111111111111111111111111',
    'SHA256:2222222222222222222222222222222222222222222',
  ],
  damaged: false,
);
final _own = ReleaseKeys(
  built: _builtIn.built,
  own: _ownShown,
  ownLine: _ownLine,
  damaged: false,
);
final _damaged = ReleaseKeys(built: _builtIn.built, damaged: true);

class _Updates extends Fake implements Updates {
  final clicks = <String>[];
  Completer<UpdateView?> _next = Completer.sync();
  var number = BigInt.zero;
  @override
  Future<UpdateView?> next({required BigInt lastNumber}) {
    expect(lastNumber, number);
    return _next.future;
  }

  @override
  Future<void> load() async => clicks.add('load');
  @override
  Future<void> cancel() async => clicks.add('cancel');

  /// Two lines are keys here. The rules are those of the backend.
  @override
  String readKey({required String line}) => switch (line.trim()) {
    _ownLine => _ownShown,
    'ssh-ed25519 OURS' => throw 'This key came with Lalia already.',
    _ => throw 'This is not a release key.',
  };
  String? refusal;
  @override
  String readAddress({required String line}) =>
      line.startsWith('https://') ? line.trim() : throw 'This is no address.';
  @override
  Future<bool> chooseKey({String? line, String? address}) async {
    clicks.add('choose $line $address');
    if (refusal case final why?) throw why;
    return true;
  }

  @override
  Future<void> look() async => clicks.add('look');

  void send({
    String? ready,
    String? offered,
    bool busy = false,
    bool asking = false,
    int? progress,
    bool removed = false,
    String? problem,
    String? restartProblem,
    bool closing = false,
    String answer = '',
    int? last,
    bool looking = false,
    ReleaseKeys keys = _builtIn,
  }) {
    number += BigInt.one;
    final pending = _next;
    _next = Completer.sync();
    pending.complete(
      UpdateView(
        number: number,
        running: '0.0.4-trial',
        offered: offered,
        ready: ready,
        loading: asking || progress != null,
        asking: asking,
        looking: looking,
        removed: removed,
        received: BigInt.from(progress ?? 0),
        size: BigInt.from(100),
        busy: busy,
        closing: closing,
        answer: answer,
        lastAnswerMs: last,
        problem: problem,
        restartProblem: restartProblem,
        keys: keys,
      ),
    );
  }
}

void main() {
  late _Updates u;
  late _Port port;
  final noon = DateTime.utc(2026, 12, 31, 12).millisecondsSinceEpoch;
  Future<void> show(
    WidgetTester tester, {
    bool both = false,
    bool developer = false,
  }) async {
    u = _Updates();
    port = _Port();
    final devices = Devices(port);
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: DevicesScope(
            devices: devices,
            signIn: () {},
            child: UpdateWindow(
              handle: developer ? null : Future.value(u),
              restart: () => u.clicks.add('restart'),
              child: SingleChildScrollView(
                child: Center(
                  child: SizedBox(
                    width: 200,
                    child: Column(
                      children: [
                        const UpdateLine(),
                        if (both)
                          UpdateSettings(
                            time: (nowMs: noon, offset: utcOffset),
                          ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
  }

  testWidgets('only a click loads or restarts; keyboard, progress and calls', (
    tester,
  ) async {
    await show(tester);
    u.send(offered: '5', busy: true);
    await tester.pump();
    expect(find.text('Load'), findsNothing);
    u.send(offered: '5');
    await tester.pump();
    final sentence = find.text('Version 5 is ready to load');
    final load = find.widgetWithText(FilledButton, 'Load');
    expect(tester.getTopLeft(load).dx, tester.getTopLeft(sentence).dx);
    expect(
      tester.getTopRight(find.byType(IconButton)).dx,
      tester.getTopRight(sentence).dx,
    );
    expect(u.clicks, isEmpty);
    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pump();
    expect(u.clicks, ['load']);
    u.send(offered: '5', asking: true);
    await tester.pump();
    expect(find.text('Loading version 5'), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsNothing);
    for (final percent in [1, 40, 100]) {
      u.send(offered: '5', progress: percent);
      await tester.pump();
      expect(find.text('Loading version 5, $percent\u00a0%'), findsOneWidget);
      expect(find.bySemanticsLabel('Loading version 5'), findsOneWidget);
      expect(
        tester
            .widget<LinearProgressIndicator>(
              find.byType(LinearProgressIndicator),
            )
            .value,
        percent / 100,
      );
    }
    await tester.tap(find.widgetWithText(FilledButton, 'Cancel'));
    u.send(ready: '5', busy: true, offered: '6');
    await tester.pump();
    expect(find.text('Version 5 is ready'), findsOneWidget);
    expect(find.text('Load'), findsNothing);
    await tester.tap(find.text('After the call'));
    u.send(ready: '5', offered: '6');
    await tester.pump();
    expect(u.clicks, ['load', 'cancel']);
    await tester.tap(find.widgetWithText(FilledButton, 'Restart now'));
    expect(u.clicks, ['load', 'cancel', 'restart']);
    u.send(ready: '5', closing: true);
    await tester.pump();
    expect(find.text('Saving, then version 5 starts'), findsOneWidget);
    expect(find.text('Restart now'), findsNothing);
  });

  testWidgets('a dismissal leaves Settings; a fault brings the line back', (
    tester,
  ) async {
    await show(tester, both: true);
    u.send(offered: '5');
    await tester.pump();
    expect(find.text('Load'), findsNWidgets(2));
    await tester.tap(find.byIcon(Icons.close));
    await tester.pump();
    expect(find.text('Load'), findsOneWidget);
    await tester.tap(find.text('Load'));
    expect(u.clicks, ['load']);
    u.send(offered: '5', problem: 'The download stopped. Load again.');
    await tester.pump();
    expect(find.text('The download stopped. Load again.'), findsNWidgets(2));
    u.send(
      ready: '5',
      offered: '6',
      restartProblem: 'Not enough space to save the choice.',
    );
    await tester.pump();
    expect(find.text('Restart now'), findsNWidgets(2));
    expect(find.text('Not enough space to save the choice.'), findsNWidgets(2));
    expect(find.text('Version 6 is ready to load'), findsOneWidget);
    expect(find.text('Version 5 is ready'), findsNothing);
    u.send(ready: '5', offered: '6');
    await tester.pump();
    expect(find.text('Restart now'), findsNWidgets(2));
    expect(find.text('Load'), findsOneWidget);
  });

  testWidgets('manual checks use read and show only the time of an answer', (
    tester,
  ) async {
    await show(tester, both: true);
    u.send();
    await tester.pump();
    expect(find.textContaining('Last looked'), findsNothing);
    expect(find.textContaining('This is version'), findsNothing);
    final check = find.widgetWithText(FilledButton, 'Look for a new version');
    await tester.tap(check);
    await tester.pump();
    expect(port.reads, 1);
    u.send(looking: true, answer: 'Looking for a new version …');
    await tester.pump();
    await tester.tap(check);
    expect(port.reads, 1);
    u.send(last: noon, answer: 'This is the newest version.');
    await tester.pump();
    expect(find.text('Last looked: 12:00'), findsOneWidget);
    u.send(
      last: noon - Duration.millisecondsPerDay,
      answer: 'The sign-in service did not answer.',
    );
    await tester.pump();
    expect(find.text('Last looked: Yesterday, 30 Dec, 12:00'), findsOneWidget);
    u.send(removed: true, ready: '5', offered: '6', last: noon);
    await tester.pump();
    expect(check, findsNothing);
    expect(find.textContaining('Last looked'), findsNothing);
    expect(find.text('This is version 0.0.4-trial.'), findsOneWidget);
    expect(find.byType(FilledButton), findsNothing);
    expect(u.clicks, isEmpty);
  });

  Finder button(String words) => find.ancestor(
    of: find.text(words),
    matching: find.byWidgetPredicate((w) => w is ButtonStyleButton),
  );
  bool enabled(WidgetTester tester, String words) =>
      tester.widget<ButtonStyleButton>(button(words)).enabled;
  Future<void> press(WidgetTester tester, String words) async {
    await tester.ensureVisible(button(words));
    await tester.pumpAndSettle();
    await tester.tap(button(words));
    await tester.pumpAndSettle();
  }

  testWidgets('a key is shown to compare, and only the form takes it', (
    tester,
  ) async {
    String? copied;
    tester.binding.defaultBinaryMessenger.setMockMethodCallHandler(
      SystemChannels.platform,
      (call) async {
        if (call.method == 'Clipboard.setData') {
          copied = (call.arguments as Map)['text'] as String;
        }
        return null;
      },
    );
    const shown =
        'SHA256: abcd efgh ijkl mnop qrst uvwx yzAB CDEF GHIJ KLMN OPQ';
    await show(tester, both: true);
    u.send();
    await tester.pump();
    expect(
      find.text('Release keys: the two that came with Lalia'),
      findsOneWidget,
    );
    expect(find.textContaining('SHA256: 1111 1111'), findsOneWidget);
    expect(find.textContaining('SHA256: 2222 2222'), findsOneWidget);
    expect(find.textContaining('Back to'), findsNothing);

    await press(tester, 'Use another key…');
    expect(find.textContaining('Ask the person in a call'), findsOneWidget);
    expect(enabled(tester, 'Use this key'), isFalse);
    for (final (line, why) in const [
      ('hello', 'This is not a release key.'),
      ('ssh-ed25519 OURS', 'This key came with Lalia already.'),
    ]) {
      await tester.enterText(find.byType(TextField).first, line);
      await tester.pumpAndSettle();
      expect(find.text(why), findsOneWidget);
      expect(enabled(tester, 'Use this key'), isFalse);
    }
    await tester.enterText(find.byType(TextField).first, _ownLine);
    await tester.pumpAndSettle();
    expect(find.text(shown), findsOneWidget);
    await press(tester, 'Cancel');
    expect(find.byType(TextField), findsNothing);
    expect(u.clicks, isEmpty, reason: 'typing and Cancel save nothing');

    await press(tester, 'Use another key…');
    await tester.enterText(find.byType(TextField).first, _ownLine);
    await tester.pumpAndSettle();
    u.refusal = 'Lalia cannot write to /versions.';
    await press(tester, 'Use this key');
    expect(find.text('Lalia cannot write to /versions.'), findsOneWidget);
    expect(find.text(shown), findsOneWidget, reason: 'the form stays');
    u.refusal = null;
    await press(tester, 'Use this key');
    expect(u.clicks, [
      'choose $_ownLine null',
      'choose $_ownLine null',
      'look',
    ]);
    expect(find.byType(TextField), findsNothing);

    u.clicks.clear();
    u.send(keys: _own, offered: '7');
    await tester.pumpAndSettle();
    expect(find.text('Release key: your own'), findsOneWidget);
    expect(find.text('Loads from: the sign-in service'), findsOneWidget);
    expect(
      find.text('Version 7 is ready to load (your own release key)'),
      findsNWidgets(2),
    );
    await tester.ensureVisible(find.text(shown));
    await tester.tap(
      find.descendant(
        of: find.ancestor(of: find.text(shown), matching: find.byType(Row)),
        matching: find.byType(IconButton),
      ),
    );
    expect(copied, _ownShown, reason: 'the gaps are only for the eye');
    await press(tester, 'Change…');
    expect(find.text(_ownLine), findsOneWidget);
    await press(tester, 'Cancel');
    await press(tester, 'Back to the keys that came with Lalia');
    expect(u.clicks, ['choose null null', 'look']);
  });

  testWidgets('an address is used with a key or alone', (tester) async {
    const fork = 'https://fork.example/lalia';
    final key = find.widgetWithText(TextField, 'Release key');
    final address = find.widgetWithText(TextField, 'Address of its releases');
    final sees = find.textContaining('your DNS service learns its name');
    await show(tester, both: true);
    u.send();
    await tester.pump();
    expect(find.textContaining('Loads from'), findsNothing);
    await press(tester, 'Use another key…');
    await tester.enterText(key, _ownLine);
    await tester.enterText(address, 'http://fork.example');
    await tester.pumpAndSettle();
    expect(find.text('This is no address.'), findsOneWidget);
    expect(sees, findsNothing);
    expect(enabled(tester, 'Use this key'), isFalse);
    await tester.enterText(address, '$fork ');
    await tester.pumpAndSettle();
    expect(sees, findsOneWidget);
    await press(tester, 'Use this key');
    expect(u.clicks, ['choose $_ownLine $fork', 'look']);

    u.clicks.clear();
    u.send(
      keys: ReleaseKeys(built: _builtIn.built, address: fork, damaged: false),
    );
    await tester.pumpAndSettle();
    expect(find.text('Loads from: $fork'), findsOneWidget);
    expect(find.textContaining('the two that came'), findsOneWidget);
    await press(tester, 'Change…');
    expect(find.text(fork), findsOneWidget);
    await tester.enterText(key, 'hello');
    await tester.pumpAndSettle();
    expect(enabled(tester, 'Use this address'), isFalse);
    await tester.enterText(key, '');
    await tester.pumpAndSettle();
    await press(tester, 'Use this address');
    await press(tester, 'Back to the sign-in service');
    expect(u.clicks, ['choose null $fork', 'look', 'choose null null', 'look']);
  });

  testWidgets('a damaged choice stops the checks and both buttons repair it', (
    tester,
  ) async {
    await show(tester, both: true);
    u.send(keys: _damaged);
    await tester.pump();
    expect(
      find.textContaining('The saved release key cannot be read.'),
      findsOneWidget,
    );
    expect(find.textContaining('SHA256'), findsNothing);
    expect(enabled(tester, 'Look for a new version'), isFalse);
    expect(enabled(tester, 'Use another key…'), isTrue);
    await press(tester, 'Back to the keys that came with Lalia');
    expect(u.clicks, ['choose null null', 'look']);
  });

  testWidgets('a version that another window took away is explained', (
    tester,
  ) async {
    const why = 'The release key was changed. This version is not started.';
    await show(tester, both: true);
    u.send(ready: '5');
    await tester.pump();
    await tester.tap(find.byIcon(Icons.close));
    await tester.pump();
    u.send(restartProblem: why);
    await tester.pump();
    expect(find.text(why), findsNWidgets(2));
    expect(find.text('Restart now'), findsNothing);
    u.send(restartProblem: why, offered: '6');
    await tester.pump();
    expect(find.text('Load'), findsNWidgets(2));
    await tester.tap(find.byIcon(Icons.close).first);
    await tester.pump();
    expect(find.text(why), findsOneWidget, reason: 'Settings keeps it');
  });

  test('only the form in Settings can choose a release key', () {
    // Extensions, links, messages and the answers of the service have no way
    // to it. Whoever adds one changes this list, and somebody reads that.
    final call = RegExp(
      r'\b(chooseKey|choose_key|save_choice|release-choice)\b',
    );
    final found = [
      for (final folder in [
        'lib',
        '../backend',
        '../bridge',
        '../experiments/highlights',
      ])
        for (final entry in Directory(folder).listSync(recursive: true))
          if (entry is File &&
              RegExp(r'\.(dart|rs|wit|py|js)$').hasMatch(entry.path) &&
              !entry.path.contains('/target/') &&
              call.hasMatch(entry.readAsStringSync()))
            entry.path,
    ]..sort();
    expect(found, [
      '../backend/api/src/api/updates.rs',
      '../backend/api/src/frb_generated.rs',
      '../backend/release/src/choice.rs',
      '../backend/release/src/choice_tests.rs',
      '../backend/release/src/trust_tests.rs',
      'lib/core/frb/api/updates.dart',
      'lib/core/frb/frb_generated.dart',
      'lib/ui/release_key.dart',
    ]);
  });

  testWidgets('a developer build offers no checks', (tester) async {
    await show(tester, both: true, developer: true);
    expect(find.text('This build has no updates.'), findsOneWidget);
    expect(find.byType(FilledButton), findsNothing);
    expect(port.reads, 0);
  });
}
