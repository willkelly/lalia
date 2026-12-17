// The store on the real core process.  Needs LALIA_CORE.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart';
import 'package:lalia/core/open_io.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_CORE'];
  final skip = executable == null ? 'LALIA_CORE is not set' : null;

  test('first-run demo has no profile, setup or real peers', () async {
    final core = await openDemo(executable: executable!);
    try {
      expect(
        core,
        isA<LocalCore>().having((c) => c.stateFile, 'state', isNull),
      );
      expect(pairingForChat(core), isNull);
      final view = core.snapshots.firstWhere((s) => s.seq == 1);
      core.send(const Command.snapshot(), 1);
      final snapshot = await view;
      expect(snapshot.simulated, isTrue);
      expect(snapshot.networkId, isNull);
      expect(snapshot.routes, isEmpty);
    } finally {
      await core.close();
    }
  }, skip: skip);

  test('a message goes to the core process and survives a restart', () async {
    final dir = await Directory.systemTemp.createTemp('lalia-test');
    addTearDown(() => dir.delete(recursive: true));
    final file = '${dir.path}/state.json';

    var core = await ProcessCore.start(executable!, stateFile: file);
    var store = Store(core, clientId: 'a');
    await until(store, (s) => s.activeChat != null);
    expect(store.state.core.simulated, isTrue);
    store.dispatch(const SelectChat('#dev'));
    store.dispatch(const DraftChanged('#dev', 'hello', 5, 5));
    store.dispatch(const Submit('#dev', nowMs: 1000));
    expect(store.state.pending, hasLength(1));
    await until(store, (s) => s.rowsOf('#dev').isNotEmpty);
    expect(store.state.pending, isEmpty);
    expect(store.state.conv('#dev').draft, '');
    final row = store.state.rowsOf('#dev').single;
    expect([row.text, row.ts, row.status], ['hello', 1000, 'queued']);
    store.dispatch(Inject(Command.online(true)));
    await until(store, (s) => s.rowsOf('#dev').single.status == 'sending');

    // Closing the core's input makes it exit cleanly, and the app notices.
    expect(await core.close(), 0);
    await until(store, (s) => s.coreStopped != null);
    store.dispose();

    core = await ProcessCore.start(executable, stateFile: file);
    store = Store(core, clientId: 'b');
    await until(store, (s) => s.rowsOf('#dev').isNotEmpty);
    final again = store.state.rowsOf('#dev').single;
    // An interrupted send goes back to the queue with its attempt kept.
    expect(
      [again.id, again.text, again.status, again.attempt],
      [row.id, 'hello', 'queued', 1],
    );
    // History present at start is not unread.
    expect(store.state.conv('#dev').unread, 0);
    expect(await core.close(), 0);
    store.dispose();
  }, skip: skip);

  test('a core that cannot start is reported and keeps the draft', () async {
    await expectLater(
      ProcessCore.start('/nonexistent/lalia-core'),
      throwsA(isA<ProcessException>()),
    );
    final store = Store(FailedCore('no core here'), clientId: 'c');
    await until(store, (s) => s.coreStopped != null);
    expect(store.state.coreStopped, 'no core here');
    store.dispatch(const Submit('#dev'));
    expect(store.state.pending, isEmpty);
    store.dispose();
  });
}
