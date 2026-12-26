// What the shared histories do not reach in the search of Ctrl+K: faults and
// chats that are being prepared. See `doc/design/search.md`, section 5.
import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';

/// It answers with [next], or throws it.
class _Core implements SearchingCore {
  final _out = StreamController<Snapshot>.broadcast(sync: true);

  /// The calls, each with whether it wanted more of the same.
  final asked = <bool>[];
  late Object next;

  @override
  Stream<Snapshot> get snapshots => _out.stream;
  @override
  void send(Command command, int seq) {}
  @override
  Future<void> close() => _out.close();

  @override
  Future<FoundPage?> findMessages(
    SearchQuestion question, {
    required bool more,
  }) async {
    if (question.words.isEmpty) return null;
    asked.add(more);
    return switch (next) {
      final FoundPage page => page,
      final fault => throw fault,
    };
  }

  /// [preparing] are the chats that cannot be searched yet.
  void show(int rev, {List<String> preparing = const []}) => _out.add(
    Snapshot.fromJson({
      'rev': rev,
      'network_id': 'a' * 64,
      'local_endpoint': 'b' * 64,
      'network_member_count': 2,
      'routes': <String, Object?>{},
      'native_channels': true,
      'finds_messages': true,
      'preparing_chats': {for (final chat in preparing) chat: 'Preparing'},
      'default_chat': generalChannel.id,
      'chats': [generalChannel.toJson()],
      'online': true,
      'rows': <Object?>[],
    }),
  );
}

List<FoundMessage> _hits(int first, int count) => [
  for (var n = first; n < first + count; n++)
    (
      row: Row(
        chat: generalChannel.id,
        id: 'm$n',
        eventId: n.toRadixString(16).padLeft(64, '0'),
        author: 'c' * 64,
        text: 'word $n',
        ts: 0,
        status: 'received',
      ),
      marks: const [(start: 0, end: 4)],
    ),
];

void main() {
  testWidgets('a fault is said, and nothing is missing without a word', (
    tester,
  ) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    String said() =>
        tester.widget<Text>(find.byKey(const ValueKey('progress'))).data!;
    int hits() => store.state.search!.hits.length;
    Future<void> type(String words) async {
      core.asked.clear();
      store.dispatch(PickerQuery(words));
      await tester.pumpAndSettle();
    }

    final other = '#native-${'1' * 64}';
    core.show(1, preparing: [other]);
    store.dispatch(const OpenPicker());

    core.next = StateError('it was closed');
    await type('word');
    expect(said(), startsWith('Could not search all messages: '));
    expect(said(), contains('it was closed'));
    expect(said(), endsWith('\nType again to retry.'));
    expect(core.asked, [false], reason: 'a fault does not ask by itself');

    core.next = FoundPage(hits: _hits(0, 40), more: true, preparing: 1);
    await type('wor');
    expect(core.asked, [false, true], reason: 'until there is enough');
    expect(hits(), 80);

    core.asked.clear();
    core.next = const FoundPage(more: false, failure: 'the disk is away');
    store.dispatch(const SearchFurther(70));
    await tester.pumpAndSettle();
    expect(core.asked, [true]);
    expect(hits(), 80, reason: 'what was found stays');
    expect(said(), 'Could not search all messages: the disk is away');

    core.asked.clear();
    core.next = FoundPage(hits: _hits(100, 40), more: true);
    core.show(2);
    await tester.pumpAndSettle();
    expect(core.asked.take(1), [false], reason: 'a chat became ready');
    expect(store.state.search!.hits.first.row.id, 'm100');
    expect(hits(), 120, reason: 'the reader stays as far down');

    core.next = const FoundPage(more: false, preparing: 2, unreadable: 1);
    await type('nowhere');
    expect(
      said(),
      'Nothing found so far. 2 chats are still being prepared. '
      '1 message could not be read.',
    );
    core.next = const FoundPage(more: false);
    await type('nowhere else');
    expect(said(), 'Nothing found.');
  });
}
