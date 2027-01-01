import 'dart:async';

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

  testWidgets('a developer build offers no checks', (tester) async {
    await show(tester, both: true, developer: true);
    expect(find.text('This build has no updates.'), findsOneWidget);
    expect(find.byType(FilledButton), findsNothing);
    expect(port.reads, 0);
  });
}
