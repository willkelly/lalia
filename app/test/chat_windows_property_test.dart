import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/hegel.dart';

const _general = '#general';
final _others = [for (final n in '1234'.split('')) n * 64];

void main() {
  property('every chat on screen shows its messages, also after a restart', (
    tc,
  ) {
    // Like the node, this core sends the messages of General and of the
    // chats that it was asked for, each chat having one.
    late UiState s;
    late Set<String> windows;
    late int rev;
    final listed = {_general};
    void apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      for (final sent in result.effects.whereType<SendCommand>()) {
        if (sent.command.op != 'snapshot') continue;
        final id = sent.command.args['chat']! as String;
        expect(windows.add(id), isTrue, reason: 'asked for once');
      }
    }

    void frame() => apply(
      CoreSnapshot(
        Snapshot(
          rev: ++rev,
          online: true,
          networkId: 'a' * 64,
          localEndpoint: 'b' * 64,
          extensions: {
            'native_channels': true,
            'chat_windows': true,
            'timeline_bounds': {for (final id in windows) id: const {}},
          },
          chats: [
            for (final id in listed)
              if (id == _general)
                generalChannel
              else
                Chat(id: id, name: 'Bob', kind: 'dm', encrypted: true),
          ],
          rows: [
            for (final id in windows.intersection(listed))
              Row(
                chat: id,
                author: 'Bob',
                id: id,
                eventId: 'f' * 64,
                text: 'in $id',
                status: 'sent',
              ),
          ],
        ),
      ),
    );
    void start() {
      s = UiState(clientId: 'test');
      windows = {_general};
      rev = 0;
      frame();
    }

    start();
    for (var i = tc.draw(integers(min: 1, max: 30)); i > 0; i--) {
      final id = tc.draw(sampled([_general, ..._others]));
      switch (tc.draw(integers(min: 0, max: 6))) {
        case 0:
          listed.add(id);
        case 1:
          if (id != _general) listed.remove(id);
        case 2 || 3:
          apply(SelectChat(id, beside: tc.draw(booleans())));
        case 4:
          final fit = tc.draw(integers(min: 1, max: 4));
          apply(ViewportChanged(fit: fit, lines: 40));
        case 5:
          start();
        default:
          frame();
      }
    }
    // The first frame can list a chat, the next one answers for it.
    frame();
    frame();
    for (final item in s.visibleItems.where((i) => listed.contains(i.chat))) {
      expect(s.rowsOf(item.chat).map((r) => r.text), ['in ${item.chat}']);
    }
  });
}
