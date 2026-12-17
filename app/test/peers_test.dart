// Two copies of the app's store, each on its own real peer process,
// talking over Iroh on this machine.  Needs LALIA_PEER.

import 'dart:io';

import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/process_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/paired_profiles.dart';
import 'support/until.dart';

void main() {
  final executable = Platform.environment['LALIA_PEER'];
  final skip = executable == null ? 'LALIA_PEER is not set' : null;

  test('two people on real peers talk and answer each other', () async {
    final root = await Directory.systemTemp.createTemp('lalia-peers');
    addTearDown(() => root.delete(recursive: true));
    final (:dirs, :ids) = await pairedProfiles(executable!, root);

    final requests = <(int, String)>[];
    Future<(ProcessCore, Store)> open(int i) async {
      final core = await ProcessCore.start(executable, stateFile: dirs[i]);
      final store = Store(
        core,
        clientId: 'c$i',
        preview: (url) async {
          requests.add((i, url));
          return LinkPreview(url, 'Example Domain', 'A test site');
        },
      );
      // Whatever happens next, the process ends before its directory goes.
      addTearDown(() async {
        await core.close();
        store.dispose();
      });
      await until(store, (s) => s.activeChat != null);
      return (core, store);
    }

    void send(Store store, String text, {String? reply}) {
      store.dispatch(const SelectChat('#dev'));
      if (reply != null) store.dispatch(Reply('#dev', reply));
      store.dispatch(DraftChanged('#dev', text, text.length, text.length));
      store.dispatch(const Submit('#dev', nowMs: 1));
    }

    var (coreA, a) = await open(0);
    final (coreB, b) = await open(1);
    for (final s in [a, b]) {
      expect(s.state.core.simulated, isFalse);
      expect(s.state.core.reactions, isTrue);
      expect(s.state.chats.map((c) => c.id), ['#dev']);
    }

    // A speaks; B hears it from A's endpoint, and A learns it arrived.
    send(a, 'hello from a');
    await until(b, (s) => s.rowsOf('#dev').isNotEmpty);
    final heard = b.state.rowsOf('#dev').single;
    expect([heard.author, heard.text], [ids[0], 'hello from a']);
    expect(heard.id, startsWith('${ids[0]}:'));
    await until(a, (s) => s.rowsOf('#dev').single.status == 'sent');
    expect(a.state.online, isTrue);
    expect(deliveryLabel(a.state.rowsOf('#dev').single), 'Sent to a peer');

    // B reacts to A's post. A sees B's endpoint; B sees its own reaction.
    final thumb = ToggleReaction('#dev', heard.id, '👍');
    b.dispatch(thumb);
    await until(a, (s) => s.rowsOf('#dev').single.reactions.containsKey('👍'));
    expect(a.state.rowsOf('#dev').single.reactions['👍']!.members, [ids[1]]);
    await until(
      b,
      (s) => s.rowsOf('#dev').single.reactions['👍']?.pending == false,
    );
    expect(b.state.rowsOf('#dev').single.reactions['👍']!.mine, isTrue);

    // B answers that message; A sees the answer attached to its own row.
    send(b, 'hello back', reply: heard.id);
    await until(a, (s) => s.rowsOf('#dev').length == 2);
    final answer = a.state.rowsOf('#dev').last;
    expect([answer.author, answer.text], [ids[1], 'hello back']);
    expect(answer.reply, a.state.rowsOf('#dev').first.id);
    await until(b, (s) => s.rowsOf('#dev').last.status == 'sent');

    // A goes away.  What B says meanwhile waits, and arrives when A is
    // back, where A's own history is still there.
    expect(await coreA.close(), 0);
    await until(b, (s) => !s.online);
    // Removing an acknowledged reaction also waits for A to return.
    b.dispatch(thumb);
    await until(
      b,
      (s) => s.row('#dev', heard.id)!.reactions['👍']?.mine == false,
    );
    expect(b.state.row('#dev', heard.id)!.reactions['👍']!.pending, isTrue);
    send(b, 'are you there');
    await until(b, (s) => s.rowsOf('#dev').length == 3);
    expect(b.state.rowsOf('#dev').last.status, isNot('sent'));
    (coreA, a) = await open(0);
    await until(a, (s) => s.rowsOf('#dev').length == 3);
    expect(a.state.rowsOf('#dev').map((r) => r.text), [
      'hello from a',
      'hello back',
      'are you there',
    ]);
    await until(b, (s) => s.rowsOf('#dev').last.status == 'sent');
    for (final s in [a, b]) {
      await until(s, (state) => state.rowsOf('#dev').first.reactions.isEmpty);
      expect(s.state.lastError, isNull);
      expect(s.state.pending, isEmpty);
    }

    const url = 'https://example.org/';
    send(b, 'Visit $url');
    await until(a, (s) => s.rowsOf('#dev').last.preview != null);
    final card = a.state.rowsOf('#dev').last.preview!;
    expect(card.url, url);
    expect(card.title, 'Example Domain');
    expect(card.description, 'A test site');
    expect(requests, [(1, url)]);
    expect(await coreA.close(), 0);
    expect(await coreB.close(), 0);
  }, skip: skip);
}
