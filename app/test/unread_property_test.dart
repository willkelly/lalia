// The numbers beside the chats are the core's, and a chat on screen gets rid
// of its own.

import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:hegeltest_flutter/hegeltest_flutter.dart';
import 'package:lalia/core/frb_core.dart';
import 'package:lalia/core/protocol.dart';
import 'package:lalia/ui/model.dart';
import 'package:lalia/ui/store.dart';

import 'support/hegel.dart';
import 'support/profiles.dart';
import 'support/until.dart';

const _general = '#general';
final _chats = [_general, for (final n in '123'.split('')) n * 64];

final _channels = _chats.take(2);

/// A message, its place on the screen and the number of its arrival.
typedef _Post = ({String id, int place, int nr, bool mine});

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  property('every chat shows what the core counts, open or not', (tc) {
    late UiState s;
    var rev = 0, nr = 0;
    // The node: it stays when the window closes, and counts further than it
    // sends rows. A report reads what stands down to a message and had come
    // when the window was read; [more] stands above all rows.
    final posts = {for (final id in _chats) id: <_Post>[]};
    final read = {for (final id in _chats) id: <int>{}};
    final more = {for (final id in _chats) id: (nr: 0, count: 0)};
    final silent = <String>{};
    var ready = true;
    var windows = {_general};
    final late = <({int seq, String? error})>[];

    // What the last frame said.
    var told = <String, int>{};
    var reports = 0;
    Set<_Post> unread(String id) => {
      for (final p in posts[id]!)
        if (!p.mine && !read[id]!.contains(p.nr)) p,
    };
    int count(String id) {
      final (:nr, :count) = more[id]!;
      final above = read[id]!.contains(nr) ? 0 : count;
      return (unread(id).length + above).clamp(0, 1000);
    }

    void apply(UiEvent event) {
      final result = step(s, event);
      s = result.state;
      for (final SendCommand(:seq, :command)
          in result.effects.whereType<SendCommand>()) {
        final chat = command.args['chat'];
        if (command.op == 'snapshot') windows.add(chat! as String);
        if (command.op != 'displayed') continue;
        reports++;
        final all = posts[chat]!;
        final at = all.indexWhere((p) => p.id == command.args['at']);
        final arrival = command.args['arrival']! as int;
        // Settings that still prepare refuse the read.
        if (ready) {
          read[chat! as String]!.addAll([
            for (final p in all.take(at + 1))
              if (p.nr <= arrival) p.nr,
            if (more[chat]!.nr <= arrival) more[chat]!.nr,
          ]);
        }
        late.add((seq: seq, error: ready ? null : 'later'));
      }
    }

    void frame({int? seq, String? error}) {
      // A chat whose number is not known shows none.
      told = {for (final id in _chats) id: ready ? count(id) : 0};
      apply(
        CoreSnapshot(
          Snapshot(
            rev: ++rev,
            seq: seq,
            error: error,
            online: true,
            networkId: 'a' * 64,
            localEndpoint: 'b' * 64,
            extensions: {
              'native_channels': true,
              'chat_windows': true,
              'chat_flags': true,
              'timeline_bounds': {
                for (final id in windows) id: {'arrival': nr},
              },
            },
            chats: [
              for (final id in _chats)
                Chat(
                  id: id,
                  name: id == _general ? 'General' : 'Bob ${id[0]}',
                  kind: _channels.contains(id) ? 'channel' : 'dm',
                  encrypted: true,
                  alert: silent.contains(id)
                      ? AlertLevel.nothing
                      : AlertLevel.everything,
                  unread: ready ? count(id) : null,
                ),
            ],
            rows: [
              for (final id in windows)
                for (final p in posts[id]!)
                  Row(
                    chat: id,
                    author: p.mine ? localMember : 'Bob',
                    id: p.id,
                    eventId: p.id,
                    place: p.id,
                    text: 'words',
                    status: 'sent',
                  ),
            ],
          ),
        ),
      );
    }

    void start() {
      s = UiState(clientId: 'test');
      told = {};
      windows = {_general};
      late.clear();
      frame();
      apply(const WindowFocusChanged(true));
    }

    // The log reports the last row on screen after every frame it paints.
    // [up] messages are below the screen.
    void paint({int up = 0}) {
      final chat = s.activeChat;
      if (chat == null) return;
      final rows = s.rowsOf(chat);
      if (rows.length <= up) return;
      final row = rows[rows.length - 1 - up];
      if (!s.shouldReportDisplay(row)) return;
      final below = {for (final r in rows.skip(rows.length - up)) r.id};
      Set<_Post> unseen() => {
        for (final p in unread(chat))
          if (below.contains(p.id)) p,
      };
      final before = unseen();
      apply(Displayed(row));
      expect(unseen(), before, reason: 'read without being on the screen');
      expect(s.shouldReportDisplay(row), isFalse, reason: 'reported twice');
    }

    void receive(String id, {required bool shown, bool mine = false}) {
      final place = tc.draw(integers(min: 0, max: 50));
      final post = (
        id: (++nr).toRadixString(16).padLeft(64, '0'),
        place: place,
        nr: nr,
        mine: mine,
      );
      posts[id]!
        ..add(post)
        ..sort((a, b) => (a.place * 1000 + a.nr) - (b.place * 1000 + b.nr));
      if (shown) frame();
    }

    void check() {
      for (final id in _chats) {
        expect(s.conv(id).unread, told[id] ?? 0, reason: 'in $id');
        expect(s.badgeCount(id), s.conv(id).unread);
        expect(s.loudCount(id), silent.contains(id) ? 0 : s.conv(id).unread);
      }
    }

    // The person sits before one chat, and all answers come.
    void settle({int up = 0}) {
      for (var n = 0; n < 4; n++) {
        paint(up: up);
        for (final (:seq, :error) in [...late]) {
          frame(seq: seq, error: error);
        }
        late.clear();
        frame();
      }
      check();
      final before = reports;
      paint(up: up);
      expect(reports, before, reason: 'the reports do not end');
      final chat = s.activeChat;
      if (chat == null || posts[chat]!.length <= up) return;
      final below = posts[chat]!.skip(posts[chat]!.length - up).toSet();
      expect(below, containsAll(unread(chat)), reason: 'it was on the screen');
      if (up == 0) {
        expect(count(chat), 0, reason: 'a number stays on the open chat');
      }
    }

    start();
    for (var i = tc.draw(integers(min: 1, max: 30)); i > 0; i--) {
      final id = tc.draw(sampled(_chats));
      switch (tc.draw(integers(min: 0, max: 9))) {
        case 0 || 1 || 2:
          receive(id, shown: true, mine: tc.draw(booleans()));
        case 3:
          // While the window was closed.
          for (var n = tc.draw(integers(min: 0, max: 3)); n > 0; n--) {
            receive(id, shown: false);
          }
          start();
        case 4:
          apply(SelectChat(id));
        case 5:
          if (!silent.remove(id)) silent.add(id);
          frame();
        case 6:
          // So many that only the last of them is in the window.
          more[id] = (nr: ++nr, count: tc.draw(integers(min: 900, max: 1100)));
          receive(id, shown: true);
        case 7:
          ready = !ready;
          frame();
        case 8:
          if (late.isNotEmpty) {
            final (:seq, :error) = late.removeAt(0);
            frame(seq: seq, error: error);
          }
        case 9:
          // Messages come into the open chat before and after its report.
          // The later ones can sort above it, and come before any frame
          // shows that the report was taken.
          final open = s.activeChat;
          void some() {
            if (open == null) return;
            for (var n = tc.draw(integers(min: 0, max: 2)); n > 0; n--) {
              receive(open, shown: n == 1);
            }
          }
          some();
          paint(up: tc.draw(integers(min: 0, max: 2)));
          some();
      }
      check();
      if (ready && tc.draw(booleans())) {
        settle(up: tc.draw(integers(min: 0, max: 2)));
      }
    }
    ready = true;
    frame();
    settle();
  });

  // Both found by the screens history: the link comes back while the chat is
  // open, and older messages come after the last one.
  for (final mine in [false, true]) {
    test('late messages above ${mine ? 'my own' : 'the last'} are read', () {
      var s = UiState(clientId: 'test');
      var rev = 0;
      final reports = <(Object?, Object?)>[];
      void apply(UiEvent event) {
        final result = step(s, event);
        s = result.state;
        for (final SendCommand(:command)
            in result.effects.whereType<SendCommand>()) {
          if (command.op == 'displayed') {
            reports.add((command.args['at'], command.args['arrival']));
          }
        }
      }

      // The texts in their order, with their arrivals.
      void frame(Map<String, int> rows, {required int unread}) {
        apply(
          CoreSnapshot(
            Snapshot(
              rev: ++rev,
              online: true,
              networkId: 'a' * 64,
              localEndpoint: 'b' * 64,
              extensions: {
                'native_channels': true,
                'chat_windows': true,
                'timeline_bounds': {
                  _general: {'arrival': rows.values.fold(0, max)},
                },
              },
              chats: [
                Chat(
                  id: _general,
                  name: 'General',
                  kind: 'channel',
                  encrypted: true,
                  unread: unread,
                ),
              ],
              rows: [
                for (final MapEntry(key: text, value: arrival) in rows.entries)
                  Row(
                    chat: _general,
                    author: arrival == 0 ? localMember : 'Alice',
                    id: text,
                    eventId: text,
                    place: text,
                    text: text,
                    status: 'sent',
                  ),
              ],
            ),
          ),
        );
        final last = s.rowsOf(_general).lastOrNull;
        if (last != null && s.shouldReportDisplay(last)) apply(Displayed(last));
      }

      frame({}, unread: 0);
      apply(const WindowFocusChanged(true));
      apply(const SelectChat(_general));
      final newest = {'newest': mine ? 0 : 1};
      frame(newest, unread: mine ? 0 : 1);
      expect(reports, mine ? isEmpty : [('newest', 1)]);
      reports.clear();
      // The core has taken the report, and then counts the late one.
      frame({'late': 2, ...newest}, unread: 1);
      frame({'late': 2, ...newest}, unread: 1);
      expect(reports, [('newest', 2)], reason: 'once');
      frame({'later': 3, 'late': 2, ...newest}, unread: 1);
      expect(reports, [('newest', 2), ('newest', 3)]);
    });
  }

  test('Mentions on real nodes keeps a read message in the list', () async {
    final root = await Directory.systemTemp.createTemp('lalia-mentions-');
    addTearDown(() => root.delete(recursive: true));
    final alice = await foundCore('${root.path}/alice', memberName: 'Alice');
    addTearDown(alice.close);
    final bob = await joinCore(alice, '${root.path}/bob', memberName: 'Bob');
    final reader = Store(bob, clientId: 'bob');
    addTearDown(() async {
      await bob.close();
      reader.dispose();
    });
    reader
      ..dispatch(const ViewportChanged(fit: 2, lines: 40))
      ..dispatch(const WindowFocusChanged(true));
    await until(reader, (s) => s.canSendText(_general));
    reader.dispatch(const SelectChat(_general));
    await until(reader, (s) => s.activeChat == _general);
    const named = 'Hello @Bob';
    for (final (i, text) in [named, 'Plain'].indexed) {
      alice.send(Command.submit(chat: _general, id: text, text: text), i + 1);
      await until(reader, (s) => s.rowsOf(_general).any((r) => r.text == text));
    }
    await until(reader, (s) => s.unreadMentions == 1);
    Row last() => reader.state.rowsOf(_general).last;
    expect(reader.state.shouldReportDisplay(last()), isTrue);

    Future<void> open([String? expected = named]) async {
      reader.dispatch(const OpenMentions());
      await until(
        reader,
        (s) => switch (s.dialog) {
          MentionsDialog d => !d.reading,
          _ => false,
        },
      );
      final d = reader.state.dialog;
      if (d is! MentionsDialog) fail('Mentions closed');
      expect(d.failed || d.more || d.incomplete, isFalse);
      if (expected == null) {
        expect(d.rows, isEmpty);
        return;
      }
      final hit = d.rows.single;
      expect(hit.chat, _general);
      expect(hit.text, expected);
      expect(hit.namesMe, isTrue);
      expect(reader.state.shouldReportDisplay(last()), isFalse);
    }

    await open();
    expect(reader.state.chat(_general)!.unread, 2);
    expect(reader.state.unreadMentions, 1);
    reader.dispatch(const Escape());
    expect(reader.state.dialog, isNull);
    expect(reader.state.shouldReportDisplay(last()), isTrue);
    reader.dispatch(Displayed(last()));
    await until(
      reader,
      (s) => s.chat(_general)?.unread == 0 && s.unreadMentions == 0,
    );
    expect(reader.state.unreadMentions, 0);
    await open();
    expect(reader.state.unreadMentions, 0);
    reader.dispatch(const Escape());

    // The original named Bob. Edits change the list and highlighting,
    // but this post remains read even when the name comes back.
    Row first() => reader.state.rowsOf(_general).first;
    var target = first;
    var seq = 2;
    Future<void> edit(String text, {required bool calls, int badge = 0}) async {
      final id = target().eventId!;
      seq++;
      alice.send(
        Command.editPost(
          chat: _general,
          msg: id,
          text: text,
          base: sha256.convert(utf8.encode(target().text)).toString(),
          opid: 'edit-$seq',
        ),
        seq,
      );
      await until(reader, (s) => target().text == text);
      expect(target().eventId, id);
      expect(target().namesMe, calls);
      expect(reader.state.chat(_general)!.unread, 0);
      await open(calls ? text : null);
      await until(reader, (s) => s.unreadMentions == badge);
      expect(reader.state.unreadMentions, badge);
      reader.dispatch(const Escape());
    }

    await edit('Everyone', calls: false);
    await edit('Again @Bob', calls: true);
    await edit('Still @Bob', calls: true);
    await edit('Removed', calls: false);
    target = last;
    expect(last().text, 'Plain');
    await edit('New @Bob', calls: true, badge: 1);
    final old = last();
    await edit('Correction @Bob', calls: true, badge: 1);
    expect(last().mentionVersion, isNot(old.mentionVersion));
    await bob.markEditsSeen([old]);
    expect(reader.state.unreadMentions, 1);
    await open('Correction @Bob');
    final dialog = reader.state.dialog;
    if (dialog is! MentionsDialog) fail('Mentions closed');
    final hit = dialog.rows.single;
    expect(hit.mentionVersion, last().mentionVersion);
    await bob.markEditsSeen([hit]);
    await until(reader, (s) => s.unreadMentions == 0);
    reader.dispatch(const Escape());
    await edit('Another correction @Bob', calls: true);
    await edit('No name', calls: false);
    await edit('Back @Bob', calls: true, badge: 1);
    await edit('Never mind', calls: false);
  });

  test(
    'on real nodes, what stands below the screen stays unread',
    () async {
      final root = await Directory.systemTemp.createTemp('lalia-unread-');
      addTearDown(() => root.delete(recursive: true));
      final alice = await foundCore('${root.path}/alice', memberName: 'Alice');
      addTearDown(alice.close);
      final bob = await joinCore(alice, '${root.path}/bob', memberName: 'Bob');
      final reader = Store(bob, clientId: 'bob');
      addTearDown(() async {
        await bob.close();
        reader.dispose();
      });
      final away = '${root.path}/carol';
      var carol = await joinCore(alice, away, memberName: 'Carol');
      addTearDown(() => carol.close());
      reader
        ..dispatch(const ViewportChanged(fit: 2, lines: 40))
        ..dispatch(const WindowFocusChanged(true));
      await until(reader, (s) => s.canSendText(_general));
      reader.dispatch(const SelectChat(_general));
      await until(reader, (s) => s.activeChat == _general);
      await sees(
        carol,
        (s) => s.chats.any((c) => c.id == _general && c.unread != null),
      );

      var seq = 1000;
      List<Row> rows() => reader.state.rowsOf(_general);
      int count() => reader.state.chat(_general)!.unread!;

      // The chat stands with [up] messages below the screen.
      Future<void> look({required int up}) async {
        final all = rows();
        if (all.length <= up) return;
        final last = all[all.length - 1 - up];
        if (!reader.state.shouldReportDisplay(last)) return;
        reader.dispatch(Displayed(last));
        await until(reader, (s) => s.displaying.isEmpty);
        expect(
          reader.state.shouldReportDisplay(last),
          isFalse,
          reason: 'reported twice',
        );
      }

      // Carol writes while she is apart, and her messages come last.
      Future<List<String>> history(List<String> writers, int up) async {
        if ((reader.state.chat(_general)!.unread ?? 0) > 0) {
          await look(up: 0);
          await until(reader, (s) => s.chat(_general)!.unread == 0);
        }
        await carol.close();
        carol = await FrbCore.openLocal(dataDir: away, localOnly: true);
        final texts = <String>[];
        bool has(Snapshot s, String text) => s.rows.any((r) => r.text == text);
        for (final writer in writers) {
          final text = '$writer ${++seq}';
          texts.add(text);
          final core = {'Alice': alice, 'Bob': bob, 'Carol': carol}[writer]!;
          core.send(Command.submit(chat: _general, id: text, text: text), seq);
          await sees(core, (s) => has(s, text));
          await until(reader, (s) => writer == 'Carol' || has(s.core, text));
        }
        connect(bob, carol);
        final theirs = writers.where((w) => w != 'Bob').length;
        await until(
          reader,
          (s) =>
              texts.every((t) => has(s.core, t)) &&
              s.chat(_general)!.unread == theirs,
        );
        final all = rows();
        final below = all.skip(all.length - up);
        await look(up: up);
        expect(count(), below.where((r) => !r.outgoing).length);
        await look(up: 0);
        expect(count(), 0, reason: 'all of it was on the screen');
        return [
          for (final r in all)
            if (texts.contains(r.text)) r.text.split(' ').first,
        ];
      }

      // Carol's is on the screen. Alice's is below it and came before it.
      expect(await history(['Carol', 'Alice'], 1), ['Carol', 'Alice']);
      await checkProperty((tc) async {
        final writers = tc.draw(
          lists(sampled(['Alice', 'Bob', 'Carol']), minSize: 1, maxSize: 6),
        );
        await history(writers, tc.draw(integers(min: 0, max: writers.length)));
      }, testCases: 15);
    },
    timeout: const Timeout(Duration(minutes: 4)),
  );

  test('a number over 999 is cut', () {
    expect([0, 999, 1000].map(UiState.unreadLabel), ['0', '999', '999+']);
  });
}
