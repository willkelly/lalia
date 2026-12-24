// Problems the core reports.

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/open_io.dart' show FailedCore;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/sim.dart';
import 'support/until.dart';

void main() {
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

  test('a core that cannot start is reported, and nothing is sent', () async {
    final store = Store(FailedCore('no core here'), clientId: 'c');
    await until(store, (s) => s.coreStopped != null);
    expect(store.state.coreStopped, 'no core here');
    store.dispatch(const Submit('#dev'));
    expect(store.state.pending, isEmpty);
    store.dispose();
  });
}
