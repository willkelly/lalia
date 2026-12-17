// Problems the core reports, and cores that stop making sense.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/sim.dart';
import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_CORE'];
  final skip = executable == null ? 'LALIA_CORE is not set' : null;

  Snapshot unprompted(Sim sim, String? error) => Snapshot(
    rev: sim.s.core.rev + 1,
    error: error,
    online: sim.s.online,
    chats: sim.s.chats,
    rows: sim.s.core.rows,
  );

  test('a problem the core reports unprompted passes when it does', () {
    final sim = Sim();
    sim.fire(CoreSnapshot(unprompted(sim, 'could not save')));
    expect(sim.s.lastError, 'could not save');
    expect(sim.s.errorUnprompted, isTrue);
    sim.fire(CoreSnapshot(unprompted(sim, null)));
    expect(sim.s.lastError, isNull);
  });

  test('an unprompted snapshot does not clear a refusal', () {
    final sim = Sim();
    // Retrying in a conversation that does not exist is refused.
    sim.run(Inject(Command.retry(chat: '#nowhere', id: 'x')));
    expect(sim.s.lastError, isNotNull);
    expect(sim.s.errorUnprompted, isFalse);
    final refusal = sim.s.lastError;
    sim.fire(CoreSnapshot(unprompted(sim, null)));
    expect(sim.s.lastError, refusal);
  });

  test('a preview answer neither raises nor clears a command refusal', () {
    final sim = Sim();
    const card = LinkPreview('https://example.org/', 'Example', '');
    sim.run(Inject(Command.preview('#dev', 'missing', card)));
    expect(sim.s.lastError, isNull);
    sim.receive('#dev', 'received', card.url);
    sim.run(Inject(Command.retry(chat: '#nowhere', id: 'x')));
    final refusal = sim.s.lastError;
    expect(refusal, isNotNull);
    sim.run(Inject(Command.preview('#dev', 'received', card)));
    expect(sim.rows('#dev').single.preview?.title, card.title);
    expect(sim.s.lastError, refusal);
    expect(sim.s.previewing, isEmpty);
  });

  test('half a surrogate pair is replaced, not sent', () {
    expect(wellFormed('plain 🎉 text'), 'plain 🎉 text');
    expect(wellFormed('\ud83dhi'), '�hi');
    expect(wellFormed('hi\ude00'), 'hi�');
    expect(wellFormed('a\ud83d😀b'), 'a�😀b');
    expect(wellFormed(''), '');
  });

  test('text with half a surrogate pair still becomes a message', () async {
    final core = await ProcessCore.start(executable!);
    final store = Store(core, clientId: 'a');
    await until(store, (s) => s.activeChat != null);
    store.dispatch(const SelectChat('#dev'));
    store.dispatch(const DraftChanged('#dev', '\ud83dhi', 3, 3));
    store.dispatch(const Submit('#dev', nowMs: 1));
    await until(store, (s) => s.rowsOf('#dev').isNotEmpty);
    expect(store.state.rowsOf('#dev').single.text, '�hi');
    expect(store.state.pending, isEmpty);
    expect(store.state.lastError, isNull);
    expect(store.state.conv('#dev').draft, '');
    await core.close();
    store.dispose();
  }, skip: skip);

  test(
    'a core that writes nonsense is stopped and the draft returns',
    () async {
      final dir = await Directory.systemTemp.createTemp('lalia-test');
      addTearDown(() => dir.delete(recursive: true));
      // Answers the first command properly, the second with nonsense, and
      // then would go on running.
      final real = executable!;
      final script = File('${dir.path}/core.sh');
      await script.writeAsString('''
read -r first
printf '%s\\n' "\$first" | "$real"
read -r second
echo 'this is not a snapshot'
exec cat > /dev/null
''');
      // ProcessCore passes one argument, here the script for the shell.
      final core = await ProcessCore.start('/bin/sh', stateFile: script.path);
      final store = Store(core, clientId: 'a');
      await until(store, (s) => s.activeChat != null);
      store.dispatch(const SelectChat('#dev'));
      store.dispatch(const DraftChanged('#dev', 'keep me', 7, 7));
      store.dispatch(const Submit('#dev', nowMs: 1));
      expect(store.state.conv('#dev').draft, '');
      await until(store, (s) => s.coreStopped != null);
      expect(
        store.state.coreStopped,
        'The core wrote something that is no snapshot.',
      );
      expect(store.state.conv('#dev').draft, 'keep me');
      expect(store.state.pending, isEmpty);
      // It was stopped, not left running: this would never complete.
      expect(await core.close(), isNot(0));
      store.dispose();
    },
    skip: skip,
  );
}
