// What the shared histories do not reach in the search of Ctrl+K: faults and
// chats that are being prepared. See `doc/design/search.md`, section 5.
import 'dart:async';

import 'package:flutter/material.dart' hide Row;
import 'package:flutter_test/flutter_test.dart';
import 'package:lalia/core/core.dart' show WriterNames;
import 'package:lalia/core/outside.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/core/search.dart';
import 'package:lalia/ui/model.dart';

import 'support/app.dart';

/// It answers with [next], or throws it.
class _Core implements SearchingCore, WriterNames {
  final _out = StreamController<Snapshot>.broadcast(sync: true);

  /// The calls, each with whether it wanted more of the same.
  final asked = <bool>[];
  final writers = <Set<String>>[];
  @override
  void askWriterNames(Set<String> ids) => writers.add(ids);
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
  void show(
    int rev, {
    List<String> preparing = const [],
    List<Row> rows = const [],
    String? alert,
    Map<String, String?>? writers,
  }) => _out.add(
    Snapshot.fromJson({
      'rev': rev,
      'network_id': 'a' * 64,
      'local_endpoint': 'b' * 64,
      'network_member_count': 2,
      'routes': <String, Object?>{},
      'native_channels': true,
      'finds_messages': true,
      'writer_names': ?writers,
      'preparing_chats': {for (final chat in preparing) chat: 'Preparing'},
      'default_chat': generalChannel.id,
      'chats': [
        generalChannel.toJson(),
        if (rows.isNotEmpty)
          const Chat(
            id: '#elsewhere',
            name: 'Elsewhere',
            kind: 'channel',
          ).toJson(),
      ],
      'online': true,
      'rows': [for (final row in rows) row.toJson()],
      if (alert != null)
        'alerts': {
          'rings': 0,
          'chats': [
            {
              'chat': generalChannel.id,
              'number': 1,
              'count': 1,
              'item': 'e' * 64,
              'author': 'c' * 64,
              'outside': '',
              'text': alert,
            },
          ],
        },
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
  testWidgets('only the mentions in view ask for names', (tester) async {
    final core = _Core();
    final store = await pumpApp(tester, core: core);
    Row row(int id, String text, {bool mirrored = true, String? chat}) => Row(
      chat: chat ?? generalChannel.id,
      id: 'm$id',
      eventId: id.toRadixString(16).padLeft(64, '0'),
      author: 'c' * 64,
      text: text,
      ts: 0,
      status: 'received',
      outside: mirrored ? const Outside(name: 'Ada', writerId: '8') : null,
    );
    final rows = [
      row(1, '<@1>', mirrored: false),
      row(2, '<@2> <@!2> `<@3>` ||<@8>||'),
      row(4, '<@9>', chat: '#elsewhere'),
    ];
    core.show(1, rows: rows, alert: '<@4> ||<@5>||');
    expect(core.writers.single, {'4'}, reason: 'no open pane yet');
    store.dispatch(SelectChat(generalChannel.id));
    expect(core.writers.last, {'2', '4'});
    core.show(2, rows: rows, alert: '<@4> ||<@5>||');
    expect(core.writers, hasLength(2), reason: 'no new question');
    store.dispatch(SetMessageAlerts(store.state.channelScope, text: false));
    expect(core.writers.last, {'2'});
    store.dispatch(SetMessageAlerts(store.state.channelScope, text: true));
    expect(core.writers.last, {'2', '4'});
    final reveal = ToggleSpoiler(rows[1], rows[1].text.indexOf('||'));
    store.dispatch(reveal);
    expect(core.writers.last, {'2', '4', '8'});
    store.dispatch(reveal);
    expect(core.writers.last, {'2', '4'});
    store.dispatch(const SelectChat('#elsewhere'));
    expect(core.writers.last, {'4', '9'});
    store.dispatch(SelectChat(generalChannel.id));
    expect(core.writers.last, {'2', '4'});
    core.next = FoundPage(
      more: false,
      hits: [
        (row: row(3, 'word <@6> ||<@7>||'), marks: const [(start: 0, end: 4)]),
      ],
    );
    store.dispatch(const OpenPicker());
    store.dispatch(PickerQuery('word'));
    await tester.pumpAndSettle();
    expect(core.writers.last, {'2', '4', '6'});
    store.dispatch(PickerQuery(''));
    expect(core.writers.last, {'2', '4'});
    core.show(3);
    expect(core.writers.last, isEmpty);
  });

  testWidgets('a search mark inside a sign follows its label as names arrive', (
    tester,
  ) async {
    final core = _Core();
    final search = await pumpApp(tester, core: core);
    const text = '😺 <@123> ||secret <@123>|| <#7> `<@123>`';
    final row = Row(
      chat: generalChannel.id,
      id: 'hit',
      author: 'c' * 64,
      text: text,
      status: 'received',
      outside: const Outside(name: 'Ada'),
      channels: {'<#7>': generalChannel.id},
    );
    core.next = FoundPage(
      hits: [
        (
          row: row,
          marks: [
            for (final match in '123'.allMatches(text))
              (start: match.start, end: match.end),
          ],
        ),
      ],
      more: false,
    );
    core.show(1);
    search.dispatch(const OpenPicker());
    search.dispatch(const PickerQuery('123'));
    await tester.pumpAndSettle();
    expect(
      find.text('😺 @… (spoiler) #General `<@123>`', findRichText: true),
      findsOneWidget,
    );
    core.show(2, writers: {'123': 'A||B'});
    await tester.pumpAndSettle();
    final hit = find.text('😺 @A||B (spoiler) #General `<@123>`');
    final marked = <String>[];
    tester.widget<Text>(hit).textSpan!.visitChildren((s) {
      if (s.style?.fontWeight == FontWeight.w600) marked.add(s.toPlainText());
      return true;
    });
    expect(marked, ['@A||B', '123']);
    expect(core.asked, [false]);
    expect(search.state.search!.hits.single.row.text, text);
  });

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
