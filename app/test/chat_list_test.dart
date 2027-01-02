import 'dart:io';
import 'dart:ui' show PointerDeviceKind;

import 'package:flutter/gestures.dart' show kSecondaryButton;
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart'
    show booleans, integers, sampled;
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/calendar_time.dart';
import 'package:lalia/ui/channel_file_io.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/app.dart';
import 'support/hegel.dart';

const _day = Duration.millisecondsPerDay;

/// Noon in UTC.
const _start = 20000 * _day + _day ~/ 2;

/// The tables of doc/design/chat-list.md, written down once more.
class _List {
  final List<String> ids;
  _List(this.ids);

  final newest = <String, int?>{};
  final unread = <String, int>{};

  /// Those of which the core cannot say anything now.
  final unclear = <String>{};
  final archived = <String>{};
  final drafts = <String>{};
  final files = <String>{};
  List<String> order = [];
  List<String> pinned = [];
  int days = 14;
  String open = '';

  int now = _start;
  int sorted = _start;

  /// Those that stay until the next sort, and those that were found too old.
  final kept = <String>{};
  final folded = <String>{};

  bool needed(String id) =>
      open == id || drafts.contains(id) || files.contains(id);

  void sort() {
    kept.clear();
    folded.clear();
  }

  List<String> get all => [
    ...order,
    for (final id in ids)
      if (!order.contains(id)) id,
  ];
  bool quiet(String id) =>
      !archived.contains(id) &&
      !pinned.contains(id) &&
      !kept.contains(id) &&
      (folded.contains(id) || empty(id) && days > 0);

  /// What the core says. It knows of anything that came, read or not.
  bool empty(String id) => !unclear.contains(id) && newest[id] == null;

  List<String> get channels => [
    for (final id in pinned)
      if (!archived.contains(id)) id,
    for (final id in all)
      if (!archived.contains(id) && !pinned.contains(id) && !quiet(id)) id,
  ];

  void settle() {
    for (final id in ids) {
      final clear = !unclear.contains(id);
      if (archived.contains(id) ||
          needed(id) ||
          clear && (unread[id] ?? 0) > 0) {
        kept.add(id);
      } else if (newest[id] case final last? when clear) {
        days > 0 && last < sorted - days * _day ? folded.add(id) : kept.add(id);
      }
    }
  }
}

Snapshot _snapshot(int rev, _List list, {bool reverse = false}) => Snapshot(
  rev: rev,
  online: true,
  networkId: 'a' * 64,
  localEndpoint: 'b' * 64,
  extensions: const {'native_channels': true, 'chat_windows': true},
  chats: [
    for (final id in reverse ? list.ids.reversed : list.ids)
      Chat(
        id: id,
        name: id,
        kind: 'channel',
        encrypted: true,
        newestMessage: list.unclear.contains(id) ? null : list.newest[id],
        empty: list.empty(id),
        unread: list.unclear.contains(id) ? null : list.unread[id] ?? 0,
        archived: list.archived.contains(id),
      ),
  ],
  rows: const [],
  fileUses: [
    for (final id in list.files)
      FileUse(
        chat: id,
        item: '',
        part: 0,
        file: NamedFile(hash: 'c' * 64, size: 1, name: 'picture.png'),
        state: FileUseState.draft,
      ),
  ],
);

String _id(int n) => '#native-${n.toRadixString(16).padLeft(64, '0')}';

List<String> _ids(Iterable<Chat> chats) => [for (final c in chats) c.id];

void main() {
  property('every channel is in the one group that the tables say', (tc) {
    final count = tc.draw(integers(min: 2, max: 6));
    final list = _List([for (var n = 0; n < count; n++) _id(n)]);
    for (final id in list.ids) {
      if (tc.draw(booleans())) {
        list.newest[id] = _start - tc.draw(integers(min: 0, max: 40)) * _day;
      }
    }
    var s = UiState(clientId: 't');
    var rev = 0;
    void run(UiEvent event) => s = step(
      s,
      event,
      calendarTime: (nowMs: list.now, offset: utcOffset),
    ).state;
    void snapshot() {
      if (list.now ~/ _day != list.sorted ~/ _day) {
        list.sorted = list.now;
        list.sort();
      }
      run(CoreSnapshot(_snapshot(++rev, list)));
    }

    void number() {
      final archived = list.all.where(list.archived.contains);
      final places = {
        ...list.channels,
        if (s.quietOpen) ...list.all.where(list.quiet),
        ...archived.where((id) => s.archivedOpen || list.needed(id)),
        ...list.all.where(list.quiet),
        ...archived,
      };
      expect(s.numbers, {for (final (i, id) in places.indexed) id: i + 1});
    }

    snapshot();
    expect(s.activeChat, isNull);
    list.settle();
    number();
    for (var i = 0; i < 20; i++) {
      final id = tc.draw(sampled(list.ids));
      final other = tc.draw(sampled(list.ids));
      final before = (_ids(s.channels), list.sorted, list.days);
      final unknown = {
        for (final id in list.ids)
          if (list.newest[id] == null || list.unclear.contains(id)) id,
      };
      switch (tc.draw(integers(min: 0, max: 12))) {
        case 0:
          list.now += tc.draw(integers(min: 0, max: 20)) * _day;
          snapshot();
        case 1:
          list.newest[id] = list.now;
          if (id != list.open) {
            list.unread.update(id, (n) => n + 1, ifAbsent: () => 1);
          }
          snapshot();
        case 2:
          run(SelectChat(id));
          list.open = id;
          // The messages stay unread until the core answers.
          if (tc.draw(booleans())) {
            list.unread.remove(id);
            snapshot();
          }
        case 3:
          final text = tc.draw(booleans()) ? 'half' : '';
          run(DraftChanged(id, text, 0, 0));
          text.isEmpty ? list.drafts.remove(id) : list.drafts.add(id);
        case 4:
          final on = tc.draw(booleans());
          run(PinChannel(s.channelScope, id, on: on));
          if (on && !list.pinned.contains(id)) list.pinned.add(id);
          if (!on && list.pinned.remove(id)) list.kept.add(id);
        case 5:
          final after = tc.draw(booleans());
          run(MoveChannel(s.channelScope, id, other, after: after));
          final pinned = list.pinned.contains(id);
          if (id != other && pinned == list.pinned.contains(other)) {
            final part = pinned ? list.pinned : list.all;
            part
              ..remove(id)
              ..insert(part.indexOf(other) + (after ? 1 : 0), id);
            if (!pinned) list.order = part;
          }
        case 6:
          list.archived.contains(id)
              ? list.archived.remove(id)
              : list.archived.add(id);
          snapshot();
        case 7:
          final days = tc.draw(sampled(quietChoices.keys.toList()));
          run(SetQuietDays(s.channelScope, days));
          if (days != list.days) list.sort();
          list.days = days;
        case 8:
          run(ToggleGroup(archived: tc.draw(booleans())));
        case 9:
          // Erased, prepared again, or known for the first time.
          list.newest[id] = tc.draw(booleans())
              ? null
              : _start - tc.draw(integers(min: 0, max: 40)) * _day;
          snapshot();
        case 10:
          list.files.contains(id) ? list.files.remove(id) : list.files.add(id);
          snapshot();
        case 11:
          // Between digits the directory adds two channels, then reverses.
          // The jump keeps its target and the channels keep their first order.
          final numbers = s.numbers;
          final n = numbers[id]!;
          run(const JumpStart());
          run(JumpDigit(n ~/ 10));
          list.ids.addAll([_id(list.ids.length), _id(list.ids.length + 1)]);
          snapshot();
          run(CoreSnapshot(_snapshot(++rev, list, reverse: true)));
          list.settle();
          expect(s.numbers, numbers);
          expect(_ids(s.channels), list.channels);
          run(JumpDigit(n % 10));
          expect(s.activeChat, id);
          list.open = id;
        case 12:
          list.unclear.contains(id)
              ? list.unclear.remove(id)
              : list.unclear.add(id);
          snapshot();
      }
      list.settle();
      number();
      if (list.sorted == before.$2 && list.days == before.$3) {
        // Nothing folds while the person looks at it.
        expect(
          _ids(s.quietChannels).where(before.$1.contains),
          everyElement(isIn(unknown)),
        );
      }
      expect(_ids(s.channels), list.channels);
      expect(_ids(s.quietChannels), list.all.where(list.quiet));
      expect(_ids(s.archivedChannels), list.all.where(list.archived.contains));
      expect(
        _ids(s.shownArchived),
        list.all.where(
          (id) =>
              list.archived.contains(id) && (s.archivedOpen || list.needed(id)),
        ),
      );
    }
  });

  test(
    'a file of 0.0.3 keeps its order, and new choices are read again',
    () async {
      final folder = Directory.systemTemp.createTempSync('chat-list');
      addTearDown(() => folder.deleteSync(recursive: true));
      final scope = step(
        UiState(clientId: 't'),
        CoreSnapshot(_snapshot(1, _List(const []))),
      ).state.channelScope;
      final file = ChannelFile(folder.path, scope);
      final first = await file.read();
      expect(first.order, isEmpty);
      expect(first.quietDays, 14);
      await file.write(
        first.copyWith(order: ['#b', '#a'], pinned: ['#c'], quietDays: 21),
      );
      final again = await ChannelFile(folder.path, scope).read();
      expect(again.order, ['#b', '#a']);
      expect(again.pinned, ['#c']);
      expect(again.quietDays, 21);
    },
  );

  test('a channel without a message is quiet until somebody writes', () {
    final list = _List([_id(1), _id(2)])..unclear.add(_id(2));
    var s = UiState(clientId: 't');
    void snapshot(int rev) => s = step(
      s,
      CoreSnapshot(_snapshot(rev, list)),
      calendarTime: (nowMs: _start, offset: utcOffset),
    ).state;
    list.newest[_id(1)] = _start;
    snapshot(1);
    expect(_ids(s.channels), [_id(1), _id(2)]);
    list.unclear.clear();
    snapshot(2);
    expect(_ids(s.channels), [_id(1)]);
    expect(_ids(s.quietChannels), [_id(2)]);
    // Something came that cannot be read yet.
    list.unclear.add(_id(2));
    snapshot(3);
    expect(_ids(s.channels), [_id(1), _id(2)]);
    list.unclear.clear();
    // Read elsewhere at once, so it never counts as unread here.
    list.newest[_id(2)] = _start;
    snapshot(4);
    expect(_ids(s.channels), [_id(1), _id(2)]);
    expect(s.quietChannels, isEmpty);
  });

  test('the numbers follow a saved list that is read late', () {
    final list = _List([_id(1), _id(2), _id(3)]);
    list.newest.addAll({
      _id(1): _start - 20 * _day,
      _id(2): _start,
      _id(3): _start,
    });
    UiState run(UiState s, UiEvent event) =>
        step(s, event, calendarTime: (nowMs: _start, offset: utcOffset)).state;
    final first = run(UiState(clientId: 't'), CoreSnapshot(_snapshot(1, list)));
    expect(_ids(first.channels), [_id(2), _id(3)]);
    for (final (choices, order) in [
      (const ChannelPreferences(quietDays: 0), [_id(1), _id(2), _id(3)]),
      (ChannelPreferences(order: [_id(3), _id(2)]), [_id(3), _id(2)]),
      (ChannelPreferences(pinned: [_id(1)]), [_id(1), _id(2), _id(3)]),
      // The time of another version.
      (const ChannelPreferences(quietDays: 21), [_id(1), _id(2), _id(3)]),
    ]) {
      final s = run(
        first,
        ChannelPreferencesReceived(first.channelScope, choices),
      );
      expect(_ids(s.channels), order);
      expect(
        [for (final id in order) s.numbers[id]],
        [for (var n = 1; n <= order.length; n++) n],
      );
    }
  });

  Future<Store> open(WidgetTester tester) => pumpApp(
    tester,
    chats: [
      for (final name in ['a', 'b', 'c'])
        Chat(id: '#$name', name: '#$name', kind: 'channel'),
    ],
  );

  testWidgets('a channel is dragged to the place of another', (tester) async {
    final store = await open(tester);
    Future<void> drag(String from, String to) async {
      final mouse = await tester.startGesture(
        tester.getCenter(byId('chat:$from')),
        kind: PointerDeviceKind.mouse,
      );
      await mouse.moveBy(const Offset(0, 8));
      await mouse.moveTo(tester.getCenter(byId('chat:$to')));
      await tester.pump();
      await mouse.up();
      await tester.pumpAndSettle();
    }

    await drag('#a', '#c');
    expect(_ids(store.state.channels), ['#b', '#c', '#a']);
    await drag('#a', '#b');
    expect(_ids(store.state.channels), ['#a', '#b', '#c']);
    // A press alone still opens it.
    await tester.tap(byId('chat:#b'), kind: PointerDeviceKind.mouse);
    await tester.pumpAndSettle();
    expect(store.state.activeChat, '#b');
  });

  testWidgets('the menu moves and pins a channel without the mouse', (
    tester,
  ) async {
    final store = await open(tester);
    Future<void> choose(String chat, String what) async {
      await tester.tap(byId('chat:$chat'), buttons: kSecondaryButton);
      await tester.pumpAndSettle();
      await tester.tap(find.text(what));
      await tester.pumpAndSettle();
    }

    await choose('#c', 'Move up');
    expect(_ids(store.state.channels), ['#a', '#c', '#b']);
    await choose('#b', 'Pin to the top');
    expect(_ids(store.state.channels), ['#b', '#a', '#c']);
    await tester.tap(byId('chat:#b'), buttons: kSecondaryButton);
    await tester.pumpAndSettle();
    expect(find.text('Move down'), findsNothing);
    await tester.tap(find.text('Unpin'));
    await tester.pumpAndSettle();
    expect(_ids(store.state.channels), ['#a', '#c', '#b']);
  });
}
