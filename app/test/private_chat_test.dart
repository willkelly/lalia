import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest/hegeltest.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';

import 'support/hegel.dart';

void main() {
  property('a person has one private chat, however often it is asked for', (
    TestCase tc,
  ) async {
    final people = ['a' * 64, 'b' * 64];
    final online = [for (final _ in people) tc.draw(booleans())];
    // The node's chats, by person.
    final made = <String, Chat>{};
    var rev = 0;
    Snapshot news({int? seq, String? error}) => Snapshot(
      rev: ++rev,
      seq: seq,
      error: error,
      online: false,
      chats: [generalChannel, ...made.values],
      rows: const [],
      defaultChat: generalChannel.id,
      localEndpoint: '1' * 64,
      networkId: '2' * 64,
      networkMembers: {'1' * 64: '3' * 64, for (final p in people) p: p},
      routes: {
        for (final (i, p) in people.indexed)
          p: PeerRoute.fromJson({
            'status': online[i] ? 'online' : 'offline',
            'path': 'direct',
          }),
      },
      extensions: const {'private_chats': true},
    );
    var s = UiState(clientId: 'test');
    final asked = <(int, String)>[];
    void act(UiEvent event) {
      final next = step(s, event);
      s = next.state;
      for (final sent in next.effects.whereType<SendCommand>()) {
        if (sent.command.op != 'create_dm') continue;
        final [person] = sent.command.args['members']! as List<Object?>;
        asked.add((sent.seq, person! as String));
      }
    }

    act(CoreSnapshot(news()));
    act(const ViewportChanged(fit: 1, lines: 40));
    act(SelectChat(generalChannel.id));
    // The newest request that has no answer, and where it was made.
    (int seq, String person, String? from)? waiting;
    for (var i = tc.draw(integers(min: 1, max: 15)); i > 0; i--) {
      switch (tc.draw(integers(min: 0, max: 2))) {
        case 0:
          final person = tc.draw(sampled(people));
          final from = s.activeChat, before = asked.length;
          switch (tc.draw(integers(min: 0, max: 2))) {
            case 0:
              act(const OpenMembers());
              act(MessageMember(s.memberScope, person));
            case 1:
              act(const OpenPicker(filter: PickerFilter.people));
              final rows = s.pickerMatches;
              expect(rows, hasLength(people.length));
              final row = rows.singleWhere(
                (c) => c.person == person || c.id == '@$person',
              );
              act(PickerChoose(chat: row.id));
            case _:
              act(SelectChat('@$person'));
          }
          expect(s.dialog, isNull);
          if (made[person] case final chat?) {
            expect(s.activeChat, chat.id);
            expect(asked, hasLength(before));
          } else {
            expect(s.activeChat, from);
            expect(asked, hasLength(before + (waiting?.$2 == person ? 0 : 1)));
            if (waiting?.$2 != person) waiting = (asked.last.$1, person, from);
          }
        case 1:
          final chats = [generalChannel, ...made.values];
          act(SelectChat(tc.draw(sampled(chats)).id));
        case _:
          if (asked.isEmpty) continue;
          // Requests for two people can be answered in any order.
          final at = tc.draw(integers(min: 0, max: asked.length - 1));
          final (seq, person) = asked.removeAt(at);
          final before = s.activeChat;
          final refused = tc.draw(booleans());
          if (!refused) {
            made[person] ??= Chat(
              id: '${made.length + 4}' * 64,
              name: person.substring(0, 3),
              kind: 'dm',
              person: person,
            );
          }
          act(CoreSnapshot(news(seq: seq, error: refused ? 'No $seq.' : null)));
          if (refused) expect(s.lastError, 'No $seq.');
          final here = waiting?.$1 == seq && waiting?.$3 == before;
          expect(s.activeChat, !refused && here ? made[person]!.id : before);
          if (waiting?.$1 == seq) waiting = null;
          expect(s.core.chats, hasLength(1 + made.length));
      }
    }
  });

  test('a chat with an ID of the node has the same rights as General', () {
    final other = 'c' * 64, me = '1' * 64;
    final chats = [generalChannel.id, other];
    Row post(String chat, String id, {String text = 'hello'}) => Row(
      chat: chat,
      id: id,
      eventId: (chat == other ? 'd' : 'e') * 64,
      author: localMember,
      text: text,
      status: 'sent',
    );
    Snapshot news(int rev, List<Row> rows, {int? seq}) => Snapshot(
      rev: rev,
      seq: seq,
      online: false,
      reactions: true,
      chats: [
        generalChannel,
        Chat(id: other, name: 'Bob', kind: 'dm'),
      ],
      rows: rows,
      defaultChat: generalChannel.id,
      localEndpoint: me,
      networkId: '2' * 64,
      extensions: const {
        'replies': true,
        'changes_posts': true,
        'answers_actions': true,
        'native_channels': true,
      },
    );
    for (final chat in chats) {
      var s = UiState(clientId: 'test');
      List<Effect> act(UiEvent event) {
        final next = step(s, event);
        s = next.state;
        return next.effects;
      }

      act(CoreSnapshot(news(1, [for (final c in chats) post(c, 'm$c')])));
      act(const ViewportChanged(fit: 1, lines: 40));
      act(SelectChat(chat));
      final row = s.rowsOf(chat).single;
      expect(
        (s.canReply(row), s.canReact(row), s.canChange(row)),
        (true, true, true),
        reason: chat,
      );
      act(Reply(chat, row.eventId!));
      act(DraftChanged(chat, 'see https://example.com/page', 0, 0));
      final sent = act(Submit(chat)).whereType<SendCommand>().single;
      expect(sent.command.args['reply'], row.eventId, reason: chat);
      final answer = act(
        CoreSnapshot(
          news(2, [
            post(
              chat,
              '${sent.command.args['id']}',
              text: 'see https://example.com/page',
            ),
          ], seq: sent.seq),
        ),
      );
      expect(answer.whereType<FetchPreview>(), isEmpty, reason: chat);
      act(DraftChanged(chat, 'x' * (networkTextLimit + 1), 0, 0));
      expect(s.canPostDraft(chat), isFalse, reason: chat);
    }
  });
}
